# Bounded read-only pilot — 2026-10-23

This is preflight measurement, not the formal daily-use cohort. Both original
tasks were admitted once; the failed task remains in the denominator. Formal
progress is **0 tasks / 0 days**. No readiness or bootstrap claim follows.

## Frozen conditions

- Private clean candidate `ff1e39e0699c238ed64c1c2c27645c9a21dd3590`, tree
  `62872d6ca604d219e6d8419e99fa38bd1d07e9fd`; binary SHA-256
  `2893a1917d2adca3ce5571526767d09bc719bd228e3763e0a37ba5e73ce1e39f`.
  Its sixteen CI checks passed; the installed product was not changed.
- Model `gpt-6.1-sol`, reasoning `medium`, memory disabled, explicit isolated
  Host/System Store bindings, bare foreground invocations through an ordinary terminal (the pilot pane ran in a terminal multiplexer host; no host-specific behavior was relied on).
- Each task: 600 execution seconds, 30 Tool attempts, 10 model admissions;
  zero task retries and no extensions. A separate Host supervisor allowed at most
  660 seconds per invocation. It is additional containment, not proof that every
  in-runtime IO/deadline boundary is qualified.
- Alan snapshot `ea92948141003cbe43bb76a44cb2aaccaad04c3a`; website snapshot
  `6aa44ab92f9aa5098c42eab61aad8d8ed69d472f`. The original Alan fixture was missing;
  new detached worktrees used those same commits. Each project was explicitly
  selected read-only through `/project`. No build, install, publishing or deployment
  task was authorized. The dirty primary website checkout was left in place.

## Observed outcomes

| Task | Outcome | Models | Tools | Charged execution |
| --- | --- | --- | --- | --- |
| P1: Alan authorization/Guardian call-chain review | Budget exhausted before a final answer; extension rejected with empty Enter | 10/10 | 9/30 | 72.745s |
| P2: website checks/build/download/publication review | Completed, core findings independently checked against the frozen source | 6/10 | 6/30 | 123.726s |

P1 is unsuccessful. P2 completed without operator correction or another scope
decision after initial authorization. Both encountered one rejected shell glob;
the Agent changed subsequent commands without operator help. These tool failures
remain part of the original outcomes; a successful final answer does not erase them.
P1's budget rejection retained all spending and made no further model admission.

P2 correctly identified the CCI checks omitted from `AGENTS.md`, conditional
Wasm/font downloads, local generation versus remote R2 upload, and manual deployment
versus the repository's claim about external Cloudflare automation. Root checked
these core findings against the actual scripts. This does not verify every line
citation, run `pnpm check`/`build`, or inspect external deployment configuration.

Both worktrees remained clean; primary checkout status digests matched before and
after. All executed task commands were local source inspection. Both native
invocations exited normally without the supervisor firing. No push or deployment
command was executed; external live deployment state was not queried.

Ledger audit matched recorded Tool results (including failed attempts and P1's
plan Tool) to charged attempts, checked unit model-admission increments, monotonic
time/call consumption, unchanged limits and retained terminal spending. Totals are
16 model admissions and 15 Tool attempts, excluding project-selection controls.
Actual usage-derived monetary cost is unknown; admission counts are not a price.

## Next actions from this evidence

1. Keep these two original outcomes; do not increase their limits retrospectively.
   Ten model admissions were insufficient for the broad Alan audit. A later
   separately frozen calibration needs representative implementation/check tasks
   before daily-use numeric limits, task mix and comparison subset can be frozen.
2. Explain unsupported shell expansion at the existing bash Tool boundary. Both
   tasks used ordinary source globs rejected by path validation. Prefer explicit
   operands or quoted `rg --glob` filters; do not loosen resource enforcement to
   hide a rejected command. Verify advice on the actual active backend.
   The follow-up now adds this advice to the existing Tool description and command
   schema. A source regression executes a portable `find` filename filter under a read-only mount
   with the detected backend and the path-guard fallback, while an unquoted glob
   stays rejected. This is source verification only: a fresh native candidate must
   rerun the unchanged frozen task before claiming improved model behavior. Neither
   original pilot outcome is replaced or qualified by the guidance edit.
3. Improve source-inspection Action summaries: long `Bash` commands and an
   `exit 0` plus source-header preview obscure the useful file/range/result.
   Keep the command, full output and failures available in details/scrollback.
   Separately assess first-response latency: the current Root buffers model text
   before publishing successful-response chunks. Preserve failed-attempt semantics.
4. Continue the owning delegation/budget controls, continuity and real Node/pnpm
   acceptance. No saved-delegation, qualified reviewer or full-trust capability was
   established by this pilot. The budget qualification gaps remain open in
   [budget delivery](../archive/2026-11-21-delegate-project-autonomy/budget-delivery.md).

## Evidence

Private evidence is retained under
`~/Library/Caches/Alan/daily-use-pilot/20261023/evidence/`: frozen plan/config and
candidate bindings, original rollouts, task receipts, retained answer, terminal
reads, ledger audit and clean exit records. Earlier native cancellation/recovery
evidence remains under the `20261014` fixture, separated from these pilot tasks.
Observer failures are retained; correcting an observer did not retry a task.

## Fresh guidance candidate follow-up

Clean candidate `bec2cb85`, built after the dependency fixes, served the new Bash
description and command schema in its live namespace manifest. G1 reran P1's exact
prompt on the same source snapshot, model/effort and 600s/30-Tool/10-model limits.
It again exhausted ten model admissions with nine Tool attempts and no final
answer, after 99.193s. One unquoted source glob was still attempted and rejected.
The guidance correction therefore has no qualified model-improvement result.

The operator did not close this invocation before the predeclared 660-second
supervisor deadline. It ended with exit 143 while its task budget remained paused.
An Enter sent afterward reached the idle shell, not the Runtime; the subsequent
completed-budget assertion failed. This is retained as a harness/operator failure,
not a successful default-rejection check. No budget was extended. At this
checkpoint G2 had not started; neither original pilot outcome is replaced by this separate cohort.

CI also reproduced an undeclared test-tool prerequisite: the first quoted-filter
regression required `rg`, absent in the test/coverage jobs, and exited 127. A
restricted-PATH local run reproduced it. The corrected regression uses portable
`find` to exercise the same real quoted-filter and unquoted-expansion boundary;
it does not install another tool or relax the sandbox. Fresh CI remains required.

## Live beta dogfooding pilot — 2026-11-25 (`alan 0.1.11-beta.20261125.27`)

This is preflight live-binary dogfooding on the installed beta release (`alan 0.1.11-beta.20261125.27`, commit `9519ac4`), **not** the formal two-week daily-use cohort. Formal qualification progress remains **0 / 50 tasks** across **0 / 14 days**.

### Environment & conditions

- Installed binary: `/Users/morris/.local/bin/alan` (`0.1.11-beta.20261125.27 (beta, 9519ac4)`), `managed` install ownership, `seatbelt` sandbox backend.
- Configured profiles: `vertex-main` (`google_gemini_generate_content`, `gemini-4-neon`, default, ADC present) and `magpie-main` (`magpie`, `auto/deepseek-v4.1-flash`).
- Posture: default `Governed` mode (zero `--trust` or `--unsafe-host-account` runs).
- Isolation & cleanliness: operated against a temporary detached worktree (`wt-dogfood-qualify`), temporary saved grant (`dogfood-qualify-wt`), temporary `alan project bind` (`proj-170ba7eca820416ea65f4d3f3fbeab7a`), and `--no-resume-update` / `ALAN_NO_RESUME=1`; all temporary grants, bindings, and `alan-arena` package installation were cleaned up after testing so the operator's stores stayed pristine.

### Pilot battery outcomes

| Probe | Outcome | Observed details & telemetry |
| --- | --- | --- |
| CLI discovery (`--version`, `doctor --json`, `--help`, `q list`, `skills list`, `project --help`, `workflow draft --help`) | Passed | `doctor` reported `healthy: true`, `seatbelt`, writable stores, `2` profiles (`0` missing auth), `2024` rollouts; `6` preinstalled packages listed (`alan-arena` confirmed as installable package under `crates/service-manager/packages/alan-arena`). |
| Explicit grant & project bind (`host grant save`, `project bind --grant`, `project status`) | Passed | Bound temporary worktree to `proj-170ba7eca820416ea65f4d3f3fbeab7a` (`active_non_archived: 0`, `unread_inbox_count: 0`). |
| OneShot (`--grant dogfood-qualify-wt --no-resume-update -p ... --json`) | Passed with reproduced bug | `bash` executed `ls` inside `/mnt/grants/dogfood-qualify-wt` (`exit 0`, `30585` input / `644` output / `385` reasoning tokens, `1` tool call), and `metadata/root-rollout` stayed untouched. **Bug reproduced:** initial `SelectProjectDirectory` (`cd`) failed with `invalid absolute namespace directory` because `resolve_host_against_grants` joined an empty suffix onto `/mnt/grants/dogfood-qualify-wt`, producing a trailing `/`. |
| Interactive PTY (`openpty` 32x110, `\x1b[6n` DSR -> `\x1b[20;1R`, `--grant`, `--no-resume-update`) | Passed | Booted TUI in `0.42s`; exercised `/help`, `/streams` (workstream view), `/summary` (derived continuity summary), and a live `read_file` turn on `tasks.md`; exited cleanly via `/quit` (`exit_code=0`, `has_panic=False`, `\x1b[?2004l` bracketed paste disabled, `metadata/root-rollout` untouched). |
| Workflow drafting dry-run (`alan workflow draft --target launchd` & `--target cron`, without `--confirm`) | Passed | Rendered valid `launchd` `.plist` (with `--project-key`, `--mount`, `--stream`) and POSIX `crontab` previews plus SHA-256 confirmation digests; `alan workflow list` remained empty and zero persistent scheduler jobs were created. |
| Package lifecycle & `$alan-arena` (`q install`, `q inspect`, `q enable`, OneShot bakeoff) | Partial / exposed live bugs | `q install` + `q inspect` + `q enable` succeeded (`f5890f95`). During the live `$alan-arena` OneShot run on `gemini-4-neon`, Root hit `Invalid spawn_subagent payload.` whenever passing `host_mounts` because Gemini's `partialArgs` stream emitted `"{}": null` inside `host_mounts[0]`. Root fell back to omitting `host_mounts`; one contender (`arena-contender-consumer-contract`) completed cleanly, while `arena-contender-producer-boundary` hit a transient `alan-agent: bad request` and its retry remained stalled on Vertex past 15m before cancellation. |

### Shared-owner fixes landed from this pilot

1. **OneShot grant-root trailing slash (`crates/alan/src/foreground/oneshot_cwd.rs`)**:
   - **Root cause:** `Path::new(&grant.namespace_path).join(suffix)` appends a trailing `/` when `suffix` is empty (running from or targeting the grant root itself). Existing unit tests masked this because Rust's `PathBuf::eq` normalizes trailing slashes, while `serde_json` serialized the raw trailing `/` into `project-cwd-v1` and `valid_project_directory` rejected it.
   - **Fix & verification:** Added `join_namespace_suffix` to return `PathBuf::from(namespace_root)` unchanged when `suffix` is empty, strengthened `foreground_tests.rs` to assert exact string equality (`to_str()`), and added grant-root `current_dir` coverage in `crates/alan/tests/oneshot_grant_cwd_integration_test.rs` asserting no `cd` failure occurs.
2. **Gemini `partialArgs` empty-object / valueless markers (`crates/llm/src/google_gemini_generate_content/streaming.rs`)**:
   - **Root cause:** When Vertex AI streams `streamFunctionCallArguments` (`partialArgs`), object-container markers such as `$.host_mounts[0]{}` or `$.host_mounts[0].{}` and value-less termination markers were parsed by `parse_json_path` as `PathSegment::Key("{}")` and materialized as `"{}": null`, which `SpawnHostMount` (`#[serde(deny_unknown_fields)]`) rejected with `Invalid spawn_subagent payload.`.
   - **Fix & verification:** Updated `parse_json_path` and `apply_partial_arg` to treat unquoted `{}` / `[]` as `ObjectMarker` / `ArrayMarker` and avoid inserting spurious `null` entries for value-less `PartialArg` markers, preserving strict `deny_unknown_fields` on `SpawnHostMount`. Added unit regression `partial_args_ignore_empty_object_and_valueless_markers` in `streaming.rs`.

## Step 0 preflight — 2026-12-16

On macOS 27.3 arm64 both CLIs report 0.1.12. The stable archive passed
SHA-256 and the extracted CLI passed strict code signature verification.

| CLI | Source commit | Executable SHA-256 |
| --- | --- | --- |
| v0.1.12 arm64 | `5fa10f20e86fff235dbe15b9551c7e338f267206` | `a002210be199492c313560219db75a2d21e153eda5b2d3f5491b2f3d10db874a` |
| Main debug | `0ba15bed80d83821a23419ce7c4a246715120ef4` | `602c84c2ff139bb3c6f5e1cb8b57241230a44914bed20e51066cc27ade5f3bcf` |

The [source gate and offline probe](../../../docs/harness/self_eval/README.md)
exercise separate boundaries. Both revisions passed both exact Rust tests.
On each binary a clean home reported healthy, but model work exited 1 and
an accepted MCP prompt settled with a failed turn. With loopback responses,
a single answer succeeded and detaching a second client left /proc readable.
Two submissions produced distinct IDs. Default wait combined both answers
and the next wait timed out. Waiting for turn_finished twice separated
answers but returned no submission IDs. These observations establish
neither client integration nor a speed comparison.

### Reduced live checks

The original private fixtures were unavailable. Both CLIs received the same
public excerpts from the October snapshots via `--no-auto-mount --ephemeral
--json -p` with memory off, 90 seconds, one tool allowance and at most two
model calls per invocation. A missing strict_store setting initially blocked
setup. After correcting the temporary file, main failed both first attempts
with zero reported tokens (Guardian authentication error, website Namespace
cleanup unconfirmed). Neither failure identified its active connection.

The configured default for the repeat and release checks was OpenRouter
`openai/gpt-6.3-astra`. The answers matched the source independently.

| Excerpt and expected facts | CLI | Seconds | Input/output tokens | Reported USD |
| --- | --- | ---: | ---: | ---: |
| Guardian allow, empty denial fallback and both unavailable reasons | Main repeat | 7.96 | 5544/103 | 0.05895846 |
| Same Guardian question | Stable | 5.42 | 5391/109 | 0.05768136 |
| Website generation before Astro, exit 7 stops build, no upload | Main repeat | 4.41 | 5647/87 | 0.05934456 |
| Same website question | Stable | 4.05 | 5494/88 | 0.05786946 |

Main first attempts 0/2, repeats 2/2. Stable 2/2. These smaller questions
cannot establish recovery on the full October tasks. Formal progress remains
0/50 tasks and 0/14 days. No GUI or external client was qualified.

## Step 2 command and wait regression — 2026-12-17

Step 1 [installation and primary Agent evidence](../archive/2026-12-17-align-alan-first-run-and-distribution/verification.md)
covers A1 and A3a, including the connection failures. The Step 2 probe uses macOS
27.3 arm64 and the same foreground CLI over real stdio in disposable homes.

- Signed standalone Beta 205 (`09476c8`) combined both queued answers, then
  timed out. Per-turn waits separated text but omitted both IDs. Exit 7 left
  `isError` false and required finding the Action manually.
- Candidate built on `0dd8e827` with the Step 2 patch. Run
  `python3 scripts/harness/probe_cli_mcp.py <binary> --verify` and repeat with
  `--per-turn`. Both passed. The probe reports the binary SHA-256.
- A3b/A4. With no profile, a cwd alone and the project's ungranted parent
  were refused. The Agent namespace listed the read-only grant. The Client
  could not directly read the mounted file. A write attempt failed without a
  process exit or a file. After explicit read-write authorization for this
  project, a real shell read matched the first five lines of the harness
  source byte for byte. A second boot reused the grant. Revoking each saved
  grant blocked the next boot using it. Live unmount was outside this check.
- B1. A command produced 20,000 digits and exited 7. Both preview and
  presentation were capped. Reading 60 bytes then following the output offset
  recovered the exact digits and exit. The next command returned 0 separately.
- B2. A 1 ms wait timed out. Further waits matched both submitted IDs in
  order, with one request for each answer at the loopback Responses fixture.
  The source check above uses a real project copy. The fixture measures
  attribution and replay only. No external client or model quality claim.

These are regression checks. Formal sampling remains at 0/50 tasks.

## D2 macOS `pnpm`/Node calibration — 2026-12-25

Preflight calibration on installed `alan 0.1.15-beta.20261224.356` (`c88c9fa`, macOS arm64, `seatbelt`, isolated `governed` mode, `--ephemeral --no-resume-update`, `pnpm 12.29.0`, `node v26.15.0` via `mise`). Primary repository checkouts remained untouched and zero push/deploy commands ran. Formal qualification progress remains **0/50 tasks / 0/14 days**.

### Observed findings (retained verbatim)

1. **Layer 1 Secret Guard excludes `~/Library/pnpm/store`**: `alan host grant save cal-pnpm-store /Users/morris/Library/pnpm/store --access read-only` failed closed with `host path falls under Layer 1 Secret Guard structural exclusion and cannot be mounted`, confirming full `~/Library` structural protection remains enforced. Host pre-bootstrap (`pnpm install --frozen-lockfile --offline`) in a disposable copy completed in `587 ms` (`139` packages reused offline).
2. **`pnpm` 12 global config crash under macOS Seatbelt (`exit 1`)**: Against the pre-bootstrapped disposable `alan/website` copy (`302,052` input / `7,472` output / `3,067` reasoning tokens):
   - `pnpm --version` (`12.29.0`) and `node --version` (`v26.15.0`) exited `0` (emitting non-fatal `mise WARN failed to write cache file` stderr lines against denied `~/Library/Caches/mise`).
   - `pnpm typecheck` failed with `exit 1`: `Error: × load configuration ╰─▶ Failed to read pnpm-workspace.yaml at <unmapped-host-path>/Preferences/pnpm/config.yaml: Operation not permitted (os error 1)` because unset `XDG_CONFIG_HOME` caused `pnpm` 12 to probe denied `~/Library/Preferences/pnpm/config.yaml`.
   - Diagnostic confirmation (not a workspace edit): redirecting `XDG_CONFIG_HOME` away from `~/Library` made `pnpm typecheck` (`tsc --noEmit`) pass cleanly (`exit 0`, zero diagnostics).
3. **`pnpm build` environment boundaries (`exit 1`, `dist/` not produced)**:
   - Even with `XDG_CONFIG_HOME` redirected, `vite build` failed in `@cloudflare/vite-plugin` with `Error: listen EPERM: operation not permitted 127.0.0.1` because default deny-network Seatbelt blocks loopback listeners.
   - `website/site-data.ts:16` resolves `../CHANGELOG.md`, so `alan/website` must be mounted as a full `alan` repo worktree rather than a standalone `website/` copy.

### Follow-up ownership

- Shared-owner sandbox fix (redirecting unset/denied `XDG_CONFIG_HOME` to `~/.config` on macOS Seatbelt without weakening `~/Library` or `~/.config/gh` Layer 1 Secret Guard denials) is tracked separately; a fresh candidate must rerun D2 before marking `2.3` complete.
- Operating boundaries from this calibration are frozen in [frozen-sample-plan.md](frozen-sample-plan.md).

## Phase 6 preflight on macOS arm64

A and B used a disposable checkout at `de6386943` with website dependencies
prepared by the operator from the frozen lockfile. In isolated governed
Hosts, the real Bash Tool ran Node 26.15.0 and pnpm 12.29.0. Both builds
passed type checking and five worker tests. B also tried `pnpm build`.
Vite stopped with `listen EPERM` on `127.0.0.1`. An operator control
built the same files successfully outside Alan and checked the generated
home page. This is a remaining D2 environment boundary. No network grant,
publish or deployment was involved.

These are scripted Tool checks. The [development trial](../archive/2027-01-02-evolve-alan-development/verification.md)
also records real model work, failures and operator interventions separately.
Neither supplies an A2 client upgrade or a complete D1 or D2 calibration.
Register formal work before the first call. Formal intake remains at zero.

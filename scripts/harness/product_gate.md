# Desktop journeys and Agent behavior

Run `just product-gate` on macOS from the Alan checkout. Use a login session
with a desktop, Node.js 24+ and the repository Rust toolchain. Cargo needs
the locked dependencies. A run builds the CLI, native desktop and NSH test
executable, then copies the selected Cargo artifacts to a private directory
under `~/.cache`. The runtime uses temporary homes, synthetic files and local
HTTP servers. It needs neither an installed Alan nor a paid provider.

The CI workflow runs the same command for changes classified as Rust or GUI,
including the harness and workflow files. PRs targeting `stack/**` run the
same checks as PRs targeting the default branch. The repository quality check
requires a successful result whenever the suite applies. Beta calls the same
workflow on its own checkout before starting the release build, including
manual dry runs. No release secrets are passed to the suite.

## What a green result covers

| Stage | Boundary and evidence |
| --- | --- |
| grader | Rejection of missing evidence, excess work, wrong scope, leaks and missing mandatory tests |
| view-transitions | Worker updates, Tape bytes and action events projected into the Chat and Tape view trees and Monitor state. Ten histories cover both arrival orders, retention boundaries, stale events and admission. Each history has five observation points. |
| scoped-launch | A fresh Host and scripted first reply, submitted through the desktop composer handler. The NSH harness samples the rendered tree and tile identity through the first reply. A deterministic replay forces completion ahead of the first transcript. |
| project-attention | Two projects share one Host. Native NSH presses mark one report read in Monitor and route two project requests to Root for review. After a restart the operator also checks the selected child’s live Tape beside Root, then returns to the same unsent draft. The Root Agent then shows two identically titled follow-ups across repeated observations. The user approves one and rejects the other in place. Host snapshots, Inbox receipts and provider calls verify all four answers and the test checks that the Root draft, active tile and Tape stay unchanged. |
| transfer | The actual popover initiates the CLI process. A shim only supplies a disposable destination and loopback manifest. The HTTP server waits for the displayed byte counts at two barriers, with and without total length. A wrong checksum must preserve the old binary and receipt. |
| native-supervision | A separate native GUI process, inspected over its control socket, shares the fixture Host with two MCP sessions. Each delegate can publish progress only on its own target, without changing the queue. Takeover clears the preview and blocks new writes. The test also checks handback, explicit resume and project isolation. |
| behavior | A local Chat Completions endpoint sees real requests. The grader compares tool results and the final answer with independent fixture facts and submission-scoped actions. |

The report at `target/harness/product/report.json` records revision, dirty state,
stages and timings. The workflow retains only the aggregate report for 14 days.
A failing stage remains marked failed and stops later stages. Look at the job
log for the assertion. Raw profiles and the disposable copies are removed when
the harness exits. Cargo manages its ordinary reusable build cache separately.

## Extending coverage

For state transitions, vary event order, identity, delays and history size in
`apps/alan-gui/src/canvas/journeys.rs`. Derive expected order from the generated
operations, independently of rendered state. Add a required Rust test to
`JOURNEYS` if a new process-independent check is needed. A renamed or ignored
test must fail discovery. Process-dependent tests run separately with explicit
fixture environments and require a completion marker as well as exit success.

For behavior tasks, define the allowed action and the expected claim from the
fixture, then add negative controls in `test_product_eval.mjs`. Generate secrets
and marker values per run. Do not pass answers to the provider. The current
single-lookup tasks allow one correlated tool receipt and two foreground
requests. The 96,000-byte combined request ceiling leaves headroom above the
observed roughly 60,000 bytes. A lookup result must fit in 2,048 bytes. Apply
separate budgets to tasks that require different amounts of work.

The scripted provider checks the runtime, tool contract and grading path.
Request bytes measure payload growth. They cannot estimate model billing or
predict how a particular model chooses tools. For separately authorized
metered coding trials see [supervised delivery](delivery.md). The native
checks observe the semantic tree and state snapshots. Pixel layout, physical
pointer interaction and real network latency require separate verification.

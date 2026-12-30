# Compose · Apply one method to two different sets of work

## Try it

1. In Quick Open, search for two live Workstreams with similar titles. A
   release with an unknown Tool outcome is easy to miss among settled results.
   Choose **Work order…**, then **Follow Monitor**. Review the effective order,
   evaluator and proposed changes. Nothing moves until **Apply order**.
2. In Monitor, compare rows, try unknown outcomes first and accept the
   change. Search again. Only live work matching that search participates.
   A decision keeps its place and opening a result uses its original command.
3. **Pin revision** in Quick Open. Change Monitor back. The pin holds.
   **Fork** the pin and **Use original order**. Apply it, change Monitor again
   and reopen the local settings. The fork keeps both its origin and edit.
   **Undo link** restores the previous binding. **Unlink** returns to search order.

## Where reuse happens

[Monitor](../../../../apps/alan-gui/src/desktop/island/order/modify.rs)
reads its own process list. [Quick Open](../../../../apps/alan-gui/src/desktop/island/order/compose.rs)
matches first and looks up each live choice in the current project and run.
The two paths use one typed evaluator. The [ordering plan](../../../../apps/alan-gui/src/method.rs)
accepts comparable keys, partitions and eligible positions. It has no knowledge
of views or agents. Ties retain input order. Exact and partial work matches
have separate positions. Both the desktop and SDK apply the search binding.
The SDK still filters restricted commands.

Bindings are local to one device, off by default and apply across searches.
A pin identifies a rule under the recorded evaluator. An incompatible
evaluator makes the local settings unavailable. No old executable is
retained. A fork can choose the existing order or unknown first. This
qualifies composition of pure ordering. Installing a new evaluator and
composing actions with effects remain outside this proof.

## Reproducible checks

- The mounted test in [compose/tests.rs](../../../../apps/alan-gui/src/desktop/island/order/compose/tests.rs)
  supplies three synthetic work items to Monitor and two matches for
  `release`. Alpha precedes Beta initially. The follower promotes Beta,
  the pin retains Beta, the edited fork restores Alpha after reload and
  undo brings Beta back. It checks the input, focus, no additional intents
  and no persisted query, run identifiers or operation details.
- Removing continuity, project identity or census coverage, or creating an
  ambiguous run, preserves the entire original search order. No read is
  retried with broader access. Missing facts outside the query do not vote.
  Existing tests cover stale evidence. A stale review cannot commit after
  input drift. Generation checks reject a conflicting writer.
- The independent oracle compares two composed keys to a stable tuple
  ordering across 256 inputs. Separate tests project a plan onto rows of
  a different type and verify fixed slots, partitions and ties.

## Evidence and limits

Operated runtime: macOS 27.3 arm64. The GUI was exercised in a background
NSH harness with synthetic fixtures and an isolated loopback Host. No
paid model, physical keyboard or foreground visual acceptance was used.

On `56d6d4c8f`, `just verify-fast origin/main` passed 549 GUI tests with
four skipped. The local product gate passed 10 stages including 12 mounted
journeys, project decisions and the scripted access, denial and source
cases. The denial in the composition test separately removes required
observations. The Node graders passed 14 cases. Five Quint specifications,
29 active OpenSpec checks and the pre-push quality gate passed.

The first local order test assumed writable settings in the default test
environment. It now distinguishes unavailable settings from an empty valid
store. On the shared canvas the initial project decision test could dispatch
to a read-only copy of a control. The harness identifies the editable shelf
separately. The original response, receipt and unsent message checks passed.
A workstation restart interrupted a build. The reported results come
from a completed run after that restart.

[Implementation and review](https://github.com/thinksmart-systems/alan/pull/1718)
merged as `ee50f4828`. Both macOS jobs completed successfully. The
latest revision received a clean Codex review with no open threads.

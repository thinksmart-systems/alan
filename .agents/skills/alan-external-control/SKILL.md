---
name: alan-external-control
description: Use when Codex, Antigravity or another external agent inspects, delegates, resumes, tests or hands off work in Alan. Connect through native Alan MCP, preserve shared workstreams and record Dogfooding milestones.
---

# Control Alan on the user's workstation

## Connect once

1. Check `alan --version`, `alan host list --json` and `alan ns ls /agent`. Use the installed CLI and its default Host. A source worktree changes code only. Keep HOME, config, runtime directory and app identity at their defaults.
2. Use the registered `alan` MCP server (`alan mcp-serve`). If missing, use Settings → External Clients with permission and reload the client. If the Host is offline, report it. With permission start the normal foreground Host via Alan or `alan host serve --no-auto-mount --no-resume-update`. Never silently switch to a private Host.
3. Reuse your instance for the same work. For new work call `alan_start {}` once. Keep its instance_id, boot_id and target. Confirm the boot belongs to this workstation. A separate scoped Agent Process on that Host is expected. Never take over another agent or assume /agent/root is yours.
4. Treat attachment as read-only until delegated. A cwd supplies no permission. Only use explicit saved grants limited to the requested project. Keep default governance. Check the configured account and role before any paid work. Setup, inspection and progress updates require no model calls.

## Run and verify

- Use [the call sequence](references/orchestration-templates.md). Preserve submission IDs. Wait again on timeout, resolve yields within authority and verify the requested result independently.
- For differences in what the user sees, compare workstation, boot, target and delegation. Alan Anywhere must be paired with and viewing that workstation. Never turn on remote access or change pairing implicitly.
- Reserve `--isolated`, `--ephemeral`, state overrides and temporary homes for fixtures that require independent lifecycle, incompatible builds, migrations, destructive tests or fault injection. Record the reason and clean up only owned fixtures. A missing Host or rejected delegation is never an isolation reason.

## Record each milestone

When the live MCP schema lists `progress` and your own target has active delegation, call `alan_control {"instance_id":"ID","verb":"progress","args":{"text":"Codex · Integration checks passed · next verify handoff"}}` at each milestone. Use one short, non-sensitive line (240 characters maximum). Confirm `ok`. It replaces the previous live status and disappears on takeover or disconnect. If unsupported, offline or waiting for permission, skip live status and report the limitation. Never request extra authority just to report progress.

After each completed stage, verification, block or handoff, write a short Dogfooding note using the installed CLI and read it back. Keep a unique filename per stream, writer and stage. Include the workstation, target or workstream, result, evidence, friction and next step. Omit credentials, raw prompts, private paths and task data. Record any isolation reason. See [example](references/orchestration-templates.md).

Keep the scoped process alive until handoff or completion. Stop only your instance with `alan_stop`. Verify the shared Host survives. Report any failed write or unverified UI visibility. Local Memory Store notes are durable evidence. They do not themselves create a live Agent Process or sync to another workstation.

## Try a personal method without access to a Host

When the desktop executable is available, pipe one JSON object into
`alan-gui --methods --json`. Start with `{"op":"discover"}`. Use
`{"op":"inspect","program":...}` for identities, calls, source and examples.
Evaluate on the smallest supplied input, then try a counterexample.
Use `propose` with the inspected base, its `if_revision`, the new program
and the same input. Keep the original examples. Return the portable proposal
and the observed difference for review. No command installs it or reads live
work. When the operator has activated the personal_method Tool in a
[method workshop](../../../apps/alan-gui/README.md#let-an-agent-test-its-own-changes),
use discover first. Only extend in Rust for a missing operation. Use build
with a direct example and a separate ordinary caller. Keep the Rust small
and shape inputs with existing expressions. Run build twice on the same
complete program using the exact supplied input and a different counterexample.
Repair failures and repeat both checks before returning just the tested
program. A workshop error requires a fresh owner session. Never remove
compiler isolation or trust a workspace receipt as acceptance. Do not embed private rows in examples without explicit consent.

A nonzero exit carries one diagnostic. Fix syntax (`format`), reduce the
request or computation (`limit`), check references (`cycle`, `missing_method`),
check values (`type`, `missing_field`), preserve expectations (`example`) or
reinspect a changed base (`stale`). Never treat absent evidence as false.

## Why

A person returning on another device needs to see what happened, what is
available now, which claims still have evidence and what requires a decision.
A conversation alone cannot tell which of its results survived a rollback.

## What Changes

- Add an evidence-backed return view on desktop and iPhone for authorized
  work on the selected Workstation. See the [delivery map](roadmap.md).
- Start read-only. Separate current observations, historical receipts,
  missing coverage and actionable requests. Use existing owner controls.
- Prove the same scenario through real clients, including a stale second
  device and a server response lost after a simulated external commit.

## Impact

Builds on `recover-interrupted-workstation-switch` and
`resume-scoped-agent-history`. The transport, pairing and mobile approval
owners remain `add-iroh-remote-ap-access` and `add-alan-anywhere-ios-nsh`.
This change owns return-view semantics over authorized Agent files. It adds
no global task database, cloud account, execution migration, remote Host
command bypass or background monitoring.

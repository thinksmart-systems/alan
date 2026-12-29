# Saved workstation verification

## Device evidence and limits

Operated runtime: installed Alan Beta 438 on the default Mac Host, a paired cloud workstation and an iPhone Air running internal TestFlight builds. No model was configured or invoked.

- Upgrading from 0.2.11 to 0.2.12 preserved the cloud pairing. A fresh code added the Mac after a failed response read. With the cloud selected, Mac progress appeared on Home. Switching to the Mac opened its own workstream. Both pairings and the selection survived a cold launch.
- TestFlight 0.2.13 (9c446d021) retained both machines. The selected workstream appeared once in the interactive list and showed its progress in detail. Take Over cleared old progress and held control without changing the queue. Hand Back produced a new active revision. Fresh progress arrived after handback and again after a cold launch.
- Recovery was automatic but sometimes took over a minute. Six of 41 Mac samples showed no active leases across two gaps. Device Hub also disconnected. These observations do not establish the cause, per-session latency or sustained uptime.

## Source regression coverage

- `apps/alan-ios/src/remote_client_lease_tests.rs` checks independent live loopback connections and the availability of direct transports after a relay retry.
- `apps/alan-ios/src/machine_tests.rs` covers restored selection, stale commands, wake routing, disconnected peers, background transitions and damaged records.
- `apps/alan-ios/src/feedback_view_tests.rs` and `apps/alan-ios/src/hig_tests.rs` cover the visible controls and progress.

The transport retry change, receipt text and final settings layout postdate the device build. Physical validation of these changes, VoiceOver and Dynamic Type remains open. Pairing is manual and foreground polling does not imply background availability.

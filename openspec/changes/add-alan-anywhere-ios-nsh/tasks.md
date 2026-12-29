## 1. Stateless APNs Wake Bridge & Host Wake Dispatch
- [x] 1.1 Extend the M2 pairing payload (optional mobile fields) so `alan-ios` transfers its APNs device token and random `wake_secret` to the Mac Host Store during QR pairing.
- [x] 1.2 Implement host-side content-free wake dispatch on blocking Yields and ADR-0070 Proposals (respecting opt-in preferences and debouncing repeated alerts).
- [x] 1.3 Build the minimal stateless APNs wake bridge (Cloudflare Worker under `services/apns-wake-bridge/`) with rate limiting, zero storage, and zero plaintext payload inspection (live Cloudflare Worker deployment & real APNs delivery verified in 4.1).

## 2. `apps/alan-ios` Shell & `platform_ios` Bridge
- [x] 2.1 Scaffold standalone `apps/alan-ios` on `nsh` (`nsh-ui-sdk`), linking `alan-ap`, `alan-agent-protocol`, and the M2 Iroh `aP` client in pure Rust.
- [x] 2.2 Implement isolated `platform_ios` hooks: Keychain Ed25519 key storage, FaceID/TouchID biometric confirmation, camera QR scanner, APNs registration & deep-link routing, voice capture, and foreground/background lifecycle callbacks.
- [x] 2.3 Wire foreground/background lifecycle to suspend Iroh cleanly on background and reattach `leases/` on foreground without re-driving execution.

## 3. Mobile HITE Views (Yield Triage, Workstreams, Quick Capture)
- [x] 3.1 Implement **Yield Triage Cards** rendering evidence/diff previews over `aP` and gating human-only approvals / Host Mount grants behind FaceID/TouchID confirmation (`owner_mobile` role).
- [x] 3.2 Implement **Active Workstreams** view showing live progress, brief Guidance submission, and Interrupt with separate client write access settings.
- [x] 3.3 Implement **Quick Capture** with voice dictation and dispatch to the verified Root or an explicitly selected live target in the controller.
- [ ] 3.4 Extract shared UI-free `aP` projection models between `apps/alan-gui` and `apps/alan-ios` where both clients consume identical state.
- [x] 3.5 Separate an empty Root, named work and ad hoc executions on Home. Test missing identity, duplicate names, draft retention and decision access.
- [x] 3.6 Expose the project target selector in the Home composer and verify the displayed destination for both typed and dictated drafts.
- [x] 3.7 Verify recovery on the same boot, preservation of independent drafts and stale route invalidation.
- [x] 3.8 Browse scoped Root sessions, require confirmation and distinguish verified, changed and unconfirmed outcomes.
- [x] 3.9 Inspect recent messages without changing local submission receipts or dispatching input.

## 4. Real-Device Verification, PR Review & Archive Readiness
- [ ] 4.1 Verify on real iPhone hardware over cellular (5G/LTE) and Wi-Fi: QR pairing, live Cloudflare Worker + background APNs wake -> Yield approval with FaceID, Workstream guidance, voice Quick Capture, and immediate disconnect upon Mac-side revocation.
- [x] 4.2 Run `just openspec-check`, `just deny`, `just quality`, and `apps/alan-ios` build/test checks; record `Operated runtime:`.
- [x] 4.3 Open PR, pass CI and `@codex review`.
- [ ] 4.4 After real-device verification (4.1) and merge, sync `alan-anywhere-ios` spec into `openspec/specs/alan-anywhere-ios/spec.md` and archive this change under `openspec/changes/archive/YYYY-MM-DD-add-alan-anywhere-ios-nsh/`.

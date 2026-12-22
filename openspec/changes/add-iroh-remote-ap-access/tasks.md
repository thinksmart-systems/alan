## 1. Remote Access Service Core (`/srv/remote-access`)
- [ ] 1.1 Implement the `Remote Access Service` File-Server Service posted at `/srv/remote-access` (`new/clone`, `request`, `status`, `handoff`, `ctl`, and `leases/`) per `openspec/specs/remote-access-service/spec.md`.
- [ ] 1.2 Mount lineage-local `/mnt/remote` provenance files and enforce immediate remote Process lineage termination on peer revocation or lease expiry.
- [ ] 1.3 Add behavior-driven tests covering one-shot handoff, pre-handoff failure cleanup, lease reattachment without replay, and revocation lineage kill.

## 2. Iroh Byte Transport & Zero-Account Pairing
- [ ] 2.1 Add an isolated Iroh `aP` transport adapter (`alan/ap/1` ALPN, persistent Ed25519 `NodeId` in Host Store, configurable public or self-hosted `iroh-relay` URLs) and verify `just deny` compliance.
- [ ] 2.2 Implement short-lived single-use QR / token pairing (`alan/pair/1` ALPN), mutual Ed25519 allowlist persistence in Host Store, and CLI commands (`alan remote pair`, `alan remote peers`, `alan remote revoke`).
- [ ] 2.3 Add opt-in Remote Reachability mode with macOS AC sleep-prevention assertion (`IOPMAssertion`) and truthful offline reporting.
- [ ] 2.4 Add automated transport tests verifying allowlist rejection of unpaired `NodeId`s, expired pairing secret rejection, relay fallback, and immediate disconnect + lineage termination on revocation.

## 3. Mac-to-Mac Remote Attachment (`alan` CLI & `Alan.app`)
- [ ] 3.1 Implement `alan attach --remote <peer>` over Iroh `aP` with automatic `leases/` reattachment on transport drop.
- [ ] 3.2 Add Remote Reachability toggle, QR pairing display, peer revocation list, and remote host attachment to `Alan.app`.
- [ ] 3.3 Run live Mac-to-Mac field verification (across Wi-Fi, hotspot/cellular NAT, and forced network drop/reconnect) and measure direct vs relay latency.

## 4. Verification, PR Review & Archive Readiness
- [ ] 4.1 Run `just openspec-check`, `just deny`, `just quality`, and `just test`.
- [ ] 4.2 Open PR with real Mac-to-Mac `Operated runtime:` evidence, pass CI and `@codex review`.
- [ ] 4.3 After merge, sync delta specs into `openspec/specs/remote-access-service/spec.md` and archive this change under `openspec/changes/archive/YYYY-MM-DD-add-iroh-remote-ap-access/`.

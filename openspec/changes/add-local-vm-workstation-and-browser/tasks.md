## 1. Persistent Local VM Workstation Backend (`crates/os-host`)
- [ ] 1.1 Generalize the ADR-0067 `AppleContainerBackend` / `LibkrunBackend` substrate to support a persistent dual-volume `Workstation Host` VM (managed sparse private virtual disk + `aP` over `vsock`).
- [ ] 1.2 Implement Workstation VM lifecycle and storage operations (`boot`, `stop`, `snapshot`, `rollback`, `reset`) in `crates/os-host` and CLI (`alan workstation ...`) without storing VM images inside host project directories.
- [ ] 1.3 Wire the optional host-side Two-Layer Secret Guard read-only projection into the VM Workstation and verify host repo changes still require reviewed promotion.
- [ ] 1.4 Add integration tests covering snapshot/rollback isolation, Secret Guard enforcement across the VM boundary, and reviewed patch promotion.

## 2. `/mnt/browser` FileServer (`browser-fileserver`)
- [x] 2.1 Implement the isolated persistent Chromium CDP-to-`aP` FileServer (`/srv/browser` -> `/mnt/browser`) exporting `status`, commit-on-clunk `ctl`, `tabs/<id>/{meta.json,url,snapshot.txt,screenshot.png,act,events}`, and `downloads/`.
- [ ] 2.2 Implement live human takeover Yield and viewport display in `Alan.app` for login, MFA, CAPTCHA, and payment steps without persisting credentials in Tape or rollout evidence.
- [x] 2.3 Implement the opt-in, per-domain/per-tab scoped primary browser bridge (protocol/extension relay only, zero `~/Library` cookie-file reads) with a persistent visible active indicator.
- [ ] 2.4 Wire `/mnt/browser` reads into the Phase A `context_tainted` egress gate and enforce human Yield confirmation on high-impact form submissions, posts, and bridged-tab mutations.
- [ ] 2.5 Add automated tests verifying isolated-profile operation, takeover Yield flow, default-off primary bridge scoping, and taint-gated submission blocking.

## 3. Desktop Integration (`apps/alan-gui`)
- [ ] 3.1 Add Workstation placement selection (Local Host-Native vs Local VM Workstation), snapshot/rollback controls, and live `/mnt/browser` takeover viewport integration to `Alan.app`.

## 4. Verification, PR Review & Archive Readiness
- [ ] 4.1 Run `just openspec-check`, `just guard-host-source-boundaries`, `just deny`, `just quality`, and `just test`.
- [ ] 4.2 Open PR with real single-Mac Local VM and `/mnt/browser` `Operated runtime:` evidence, pass CI and `@codex review`.
- [ ] 4.3 After merge, sync delta specs into `openspec/specs/container-execution-arena/spec.md` and `openspec/specs/browser-fileserver/spec.md`, and archive under `openspec/changes/archive/YYYY-MM-DD-add-local-vm-workstation-and-browser/`.

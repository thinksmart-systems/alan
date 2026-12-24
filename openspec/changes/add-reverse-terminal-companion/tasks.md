## 1. Reverse Terminal `aP` Channel & Lifecycle (`crates/ap` & `crates/os-host`)
- [x] 1.1 Add opt-in reverse `aP` export channel support for attached clients (over both local Unix sockets and ADR-0072 Iroh QUIC connections) mounting client-exported trees exclusively at `/mnt/term` inside `Personal` Root's namespace.
- [x] 1.2 Enforce non-inheritance of `/mnt/term` into Sandboxed Workstreams by default, prohibition of raw primary-Mac shell/credential export, and immediate server-side unmount + fid invalidation on disconnect or revocation.
- [x] 1.3 Wire Phase A `context_tainted` egress gating so any tainted `Personal` Root mutation on `/mnt/term/ui/<app>` requires single-action human Yield confirmation.

## 2. `/mnt/desktop` FileServer (`desktop-fileserver`)
- [x] 2.1 Implement `/srv/desktop` -> `/mnt/desktop` (`status`, `ctl`, `windows/`, `screen`, `apps/<id>/{meta.json,snapshot,act,ctl}`) with `nsh-agent/0.3` semantic bridge preference and isolated macOS Accessibility / ScreenCaptureKit platform adapter.
- [x] 2.2 Implement per-app allowlist enforcement, sensitive-surface guards (System Settings, Keychain Access, password managers, secure-input detection), click-through visual overlay state/control hooks (native macOS floating overlay window rendering deferred to Task 3.2 in `apps/alan-gui`), and immediate Takeover halt.
- [x] 2.3 Add automated tests covering `nsh-agent/0.3` routing, unallowlisted app rejection, sensitive-app human gating, and Takeover cancellation.

## 3. Primary-Mac Two-Tier Companion UI & Auto-Revocation (`apps/alan-gui`)
- [ ] 3.1 Implement Tier 1 (one-click read-only `/mnt/term/selection` + `/mnt/term/screen`) and Tier 2 (per-app allowlist + TCC check for `/mnt/term/ui/<app>`) controls in `Alan.app`.
- [ ] 3.2 Implement click-through on-screen companion border/cursor overlay and automatic immediate revocation on toggle-off, macOS screen lock/sleep, configurable idle timeout (default 15 minutes), and global Takeover shortcut.
- [ ] 3.3 Run live field verification of both (a) MacBook -> remote Mac Mini Workstation over Iroh `aP` and (b) MacBook -> Local VM Workstation (Phase B), validating Tier 1/Tier 2 companion projection, lock/timeout/Takeover revocation, and tainted Yield blocking.

## 4. Verification, PR Review & Archive Readiness
- [ ] 4.1 Run `just openspec-check`, `just guard-host-source-boundaries`, `just deny`, `just quality`, and `just test`.
- [ ] 4.2 Open PR with real Mode A + Mode B fusion `Operated runtime:` evidence, pass CI and `@codex review`.
- [ ] 4.3 After merge, sync delta specs into `openspec/specs/remote-access-service/spec.md` and `openspec/specs/desktop-fileserver/spec.md`, and archive under `openspec/changes/archive/YYYY-MM-DD-add-reverse-terminal-companion/`.

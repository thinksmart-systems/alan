# Workstation Browser File-Server Package (`browser-fileserver`)

Pure-Rust Quartermaster (`q`) `fileserver` package projecting the Workstation
browser over `alan-ap` (`/srv/browser` -> `/mnt/browser`), plus bundled read-only
Companion Skills under `skills/`.

## Companion Skills (`skills/`)

- `browser-setup`: guides `alan q install`, `alan q enable`, isolated Workstation
  profile boundaries, and opt-in scoped primary browser bridge setup.
- `browser-automation`: guides structured DOM/accessibility inspection
  (`tabs/<id>/snapshot.txt`), ref-based actions (`tabs/<id>/act`), human takeover
  Yield handling for login/MFA/CAPTCHA/payment, and `context_tainted` submission
  gating.

## Zero Ambient Authority & Profile Isolation

Installing `browser-fileserver` via `alan q install` records the immutable
package revision in Package Service and attaches its read-only Companion Skills
(`skills_only`) unless `--catalog-only` is passed:

- **No browser process** is launched at install time.
- **No `/srv/browser` handle or `/mnt/browser` mount** is created automatically.
- **Zero `~/Library` primary-browser cookie/login reads**: the default backend
  launches Chromium strictly inside a dedicated Workstation-owned persistent
  profile directory under Alan's System Store.
- **Primary browser bridge is disabled by default** and requires explicit
  operator opt-in with a loopback relay and explicit domain/tab allowlist.

```bash
# Install catalog revision + attach read-only Companion Skills
alan q install crates/service-manager/packages/browser-fileserver

# Enable /mnt/browser read-write with network access (isolated Workstation Chromium default)
alan q enable browser-fileserver --access read-write --allow-network

# Or enable read-only inspection
alan q enable browser-fileserver --allow-network

# Single-invocation override without persisting global Root activation
alan --ephemeral --fileserver browser-fileserver:rw:net -p "Inspect https://example.com"
```

## Namespace Tree (`/mnt/browser`)

- `status` (read-only JSON): active backend (`isolated` | `primary_bridge`), active
  tabs, takeover Yield state, primary-bridge scope & visible indicator, downloads
  count, and last `ctl` receipt (zero raw Host OS paths).
- `ctl` (commit-on-clunk):
  - `open <url>`
  - `close <tab_id>`
  - `takeover <tab_id> [login|mfa|captcha|payment|manual]`
  - `release <tab_id>`
  - `switch_backend <isolated|primary_bridge>`
- `tabs/<id>/`:
  - `meta.json` — tab metadata, active takeover Yield descriptor, visible bridge indicator
  - `url` — sanitized tab URL
  - `snapshot.txt` — structured DOM/accessibility refs (`[e1]`, `[e2]`, ...) with sensitive
    input values unconditionally masked as `[REDACTED]` (paused during human takeover)
  - `screenshot.png` — PNG screenshot (refused during active human takeover)
  - `act` — commit-on-clunk ref-based actions (`click`, `type`, `navigate`, `press`,
    `select`, `scroll`, `back`, `forward`, `reload`, `submit`, `wait`); pauses with
    human takeover Yield on login, MFA, CAPTCHA, or payment steps without writing
    credentials into AgentFS, Tape, or rollout evidence
  - `events` — append-only NDJSON `aP` stream (`FileKind::Stream`)
- `downloads/<name>`: bounded range-readable files inside the isolated Workstation
  downloads staging directory (symlinks and path traversal rejected).

## Untrusted Web Content & Context Taint

All web pages, snapshots, screenshots, and downloads read from `/mnt/browser`
are non-authoritative external data and mark the calling Agent context
`context_tainted = true`, gating external form submissions, public posts,
account changes, and bridged-tab mutations behind explicit single-action human
Yield confirmation.

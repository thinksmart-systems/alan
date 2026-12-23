# Desktop File-Server Package (`desktop-fileserver`)

Quartermaster (`q`) `fileserver` package projecting per-app allowlisted desktop
observation and Accessibility actuation over `alan-ap` (`/srv/desktop` ->
`/mnt/desktop`), reusable locally by `Alan.app` for `/mnt/term/ui/<app>`.

## Zero Ambient Authority & Fail-Closed Defaults

Installing `desktop-fileserver` via `alan q install` records the immutable package
revision in Package Service and attaches its read-only Companion Skill (`desktop-setup`)
unless `--catalog-only` is passed:

- **No OS process** is started at install time.
- **No `/srv/desktop` handle or `/mnt/desktop` mount** is created automatically.
- **Empty per-app allowlist by default**: unallowlisted apps fail closed (`NoAccess`).
- **No outbound network**: `allow_network = false`.

```bash
# Install catalog revision + attach read-only Companion Skill
alan q install crates/service-manager/packages/desktop-fileserver

# Enable /mnt/desktop read-only (status, windows/, screen, apps/<id>/snapshot)
alan q enable desktop-fileserver

# Enable /mnt/desktop read-write for explicit allowlisted apps
ALAN_DESKTOPFS_ALLOW_APPS="com.apple.TextEdit,alan-gui" \
  alan q enable desktop-fileserver --access read-write

# Or activate for a single isolated invocation
ALAN_DESKTOPFS_ALLOW_APPS="com.apple.TextEdit" \
  alan --ephemeral --fileserver desktop-fileserver:ro -p "Inspect open TextEdit window"
```

## Namespace Tree (`/mnt/desktop`)

- `status` (read-only JSON): mount access, platform adapter, allowlisted apps,
  `context_tainted`, `secure_input_active`, Takeover state, click-through overlay state,
  pending human Yield requirements, and discovered `nsh-agent/0.3` bridges
- `ctl` (commit-on-clunk, narrowing-only): `refresh`, `takeover [reason]`, `cancel`,
  `disallow <app_id>`, `taint` (authority-widening verbs such as `allow`, `resume`,
  `approve-yield`, `overlay off`, and `taint off` fail closed)
- `windows/` (directory of visible allowlisted non-sensitive window IDs; `windows/<id>` returns JSON)
- `screen` (read-only JSON on-demand screenshot capture; fails closed during secure input,
  Takeover, or focused sensitive credential surfaces)
- `apps/<id>/{meta.json,snapshot,act,ctl}`:
  - Prefers `nsh-agent/0.3` semantic bridges (`/mnt/ui/<app>`) whenever an allowlisted app exposes one
  - Falls back to isolated OS Accessibility / ScreenCapture adapter otherwise
  - Routes System Settings, Keychain Access, password managers, Terminal/shell apps,
    security dialogs, and tainted mutations through single-use human Yield confirmation
  - Displays a click-through presence overlay while acting, suspends automatically on
    secure input, and halts all pending actuation immediately on Takeover

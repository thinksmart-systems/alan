---
name: desktop-setup
description: |
  Guide operator setup, explicit per-app allowlist configuration, macOS TCC permissions,
  and Takeover / Yield governance for the `desktop-fileserver` Quartermaster package
  (`/mnt/desktop`).

  Use this when:
  - Installing or enabling `desktop-fileserver` on a dedicated Workstation Host
  - Configuring explicit per-app allowlists or `nsh-agent/0.3` discovery directories
  - Inspecting `/mnt/desktop/status` for overlay, secure-input, pending Yield, or Takeover state
metadata:
  short-description: Guided setup for desktop-fileserver allowlists, TCC, and Takeover
  tags: [desktop, accessibility, nsh-agent, quartermaster, setup, fileserver, takeover]
capabilities:
  required_tools: [read_file]
---

# Desktop File-Server Setup Guide (`desktop-setup`)

Companion Skill bundled with `desktop-fileserver`. Reading this skill grants **no**
runtime, Accessibility, Screen Recording, or mount authority: the operator must explicitly
configure per-app allowlists and activate the package.

## 1. Inspect Package & Fail-Closed Defaults

```bash
alan q inspect desktop-fileserver
```

Expected defaults right after `alan q install`:
- `export_kind: fileserver`
- `root_binding: skills_only`
- `allow_network: false`
- `companion_skills: desktop-setup`

## 2. Configure Per-App Allowlist & Activate Explicitly

Unallowlisted apps always fail closed. System Settings, Keychain Access, password managers,
Terminal/shell apps, and security dialogs always require explicit single-use human Yield
even if allowlisted.

- **Read-only inspection (`status`, `windows/`, `screen`, `apps/<id>/snapshot`)**:
  ```bash
  ALAN_DESKTOPFS_ALLOW_APPS="com.apple.TextEdit" alan q enable desktop-fileserver
  ```
- **Read-write actuation (click-through overlay visible while acting; Takeover halts immediately)**:
  ```bash
  ALAN_DESKTOPFS_ALLOW_APPS="com.apple.TextEdit" alan q enable desktop-fileserver --access read-write
  ```
- **Disable runtime activation while keeping Companion Skill**:
  ```bash
  alan q disable desktop-fileserver --keep-skills
  ```

## 3. Verify Runtime Health Safely

Read `/mnt/desktop/status` to verify:
- `allowlisted_apps` contains only explicitly approved apps
- `overlay.click_through` is `true` and `secure_input_active` auto-suspends the overlay
- `takeover.active` halts all pending actuation immediately
- `pending_yields` lists any sensitive-surface or tainted-context actions awaiting human approval

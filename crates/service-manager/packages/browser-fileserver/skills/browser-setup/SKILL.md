---
name: browser-setup
description: |
  Guide operator installation, activation, isolated Chromium profile verification, and
  opt-in scoped primary browser bridge configuration for `browser-fileserver` (`/mnt/browser`).

  Use this when:
  - Installing or enabling `browser-fileserver` via Quartermaster (`alan q`)
  - Diagnosing `/mnt/browser/status`, isolated Chromium startup, or primary bridge scoping
metadata:
  short-description: Guided setup for /mnt/browser isolated Chromium and opt-in bridge
  tags: [browser, fileserver, quartermaster, setup, chromium, cdp]
capabilities:
  required_tools: [read_file]
---

# Workstation Browser File-Server Setup (`browser-setup`)

Companion Skill bundled with `browser-fileserver`. Reading this skill grants **no**
runtime, browser, network, or mount authority: the operator must explicitly run
activation commands in their terminal.

## 1. Inspect Package Defaults

```bash
alan q inspect browser-fileserver
```

Expected defaults right after `alan q install`:
- `export_kind: fileserver`
- `service_id: browser`
- `mount_path: /mnt/browser`
- `root_binding: skills_only`

## 2. Activate `/mnt/browser` Explicitly

- **Isolated Workstation Chromium (read-write with network)**:
  ```bash
  alan q enable browser-fileserver --access read-write --allow-network
  ```
- **Read-only inspection**:
  ```bash
  alan q enable browser-fileserver --allow-network
  ```
- **Single-invocation ephemeral run**:
  ```bash
  alan --ephemeral --fileserver browser-fileserver:rw:net -p "Check docs page"
  ```

## 3. Profile Isolation & Primary Browser Bridge

- By default, `/mnt/browser` runs strictly against a dedicated Workstation-owned
  persistent Chromium profile under Alan's System Store and **never** reads
  `~/Library` primary-browser cookie or credential databases.
- Primary browser bridging is **disabled by default** (`primary_bridge.enabled = false`).
  To opt in, the operator must provide a loopback CDP/extension relay URL and explicit
  approved domains or tab IDs; enablement is ephemeral (non-persistent across restarts)
  and projects a visible active indicator whenever active.

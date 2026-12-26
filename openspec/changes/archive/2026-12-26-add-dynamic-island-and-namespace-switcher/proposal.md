# Dynamic Island, Top-Left Namespace Switcher, and Contextual Files Ask Alan

## Why

As `Alan.app` expanded across a Local Host-Native Workstation, a Local Persistent VM Workstation, and `Alan Anywhere` paired remote peers, the 40 pt System Bar crowded with competing controls (`Agents Monitor`, global `Ask Alan`, centered `Alan` wordmark, `Local VM`, `Primary Browser Bridge`, `Companion /mnt/term`, `Update`, `Settings`, `Clock`). At the same time, background Yield notifications floated from the top-left over the first workspace tile, `Agents Monitor` opened as a disconnected centered modal, and the `⌘⇧B` file browser occupied the label `Namespace` even though its tabs are `Files | History`, leaving no structured way to filter workspaces by Machine/Workstation and Namespace.

## What Changes

- **Top-left Namespace Switcher (Model A — structured non-destructive scope filter)**:
  - Add a compact top-left Namespace Switcher capsule defaulting to `All Namespaces` (compacting to `All` on narrow widths) that opens a two-level popover grouped by Machine/Workstation (`This Mac · Host-Native`, `Local VM · default`, and `Alan Anywhere` paired peers) to Namespaces (`Personal` and active/open project domains only; never a second full project sidebar).
  - Absorb the right-side `Local VM` top-bar pill into the switcher and surface inline `Boot` (Local VM) and `Attach`/`Disconnect` (Alan Anywhere paired peers), truthful connection status indicators (`Direct`, `Relay`, `Reconnecting`, `Offline`), and footer shortcuts to pairing and workstation settings.
  - Apply the selected scope as a pure non-destructive filter over horizontal workspace tiles and the Spatial Dock minimap without stopping running Agents or discarding drafts in hidden scopes; keep `Settings` and `Welcome` reachable across scopes and show recovery actions when a scope has zero visible tiles.
  - Scope `⌘N` and `⌘⇧B` (`Files`) to the selected Host/Namespace; in `All Namespaces`, keep `⌘N` on Blank Draft with explicit target disclosure/selection, and display lightweight title-bar host badges only on non-local-native tiles so local Host-Native work stays clutter-free.
- **Centered `Alan` Dynamic Island and unified anchored Island Drawer**:
  - Replace the top-left `Agents Monitor` button, the top-left floating `yield_notification` card, and the disconnected centered `Agents Monitor` modal with a centered Swiss Plan 9 flat semantic capsule in the 40 pt System Bar (no black hardware notch; follows `Light`, `Dark`, and `Klein Blue` tokens and macOS Reduce Motion) inside a three-zone top bar with window-drag spacers on both left-center and center-right sides.
  - Compute Dynamic Island state globally across all attached Hosts and Namespaces (never muted by the top-left Namespace filter) with three visual states: Quiet (`Alan` wordmark only when zero Agents are running/paused and zero Yields need attention), Running (`Alan` + live running/paused status wing), and Needs You (amber highlight + global pending count, alongside the running wing when both apply).
  - Split click targets so clicking the `Alan` wordmark opens the Alan system menu and clicking the status wing toggles a unified floating Island Drawer anchored directly beneath the Dynamic Island, merging live `Yield` triage (in-place Inspect, Approve, Deny, and Answer without switching the user's active Namespace) and `Agents Monitor` (priority-sorted across all Hosts and Namespaces with host and domain badges).
- **Top-bar right zone declutter**:
  - Remove the `Local VM` pill (absorbed into Namespace Switcher) and global `Ask Alan` from the System Bar, retaining persistent safety-boundary indicators (`Companion /mnt/term` with Takeover, `Primary Browser Bridge`), `Update` ring, `Settings`, and `Clock`.
- **Files rename and contextual floating `Ask Alan`**:
  - Rename the `⌘⇧B` tile, menu entry, and Quick Open command label from `Namespace` to `Files` (matching its existing `Files | History` tabs) so `Namespace` belongs exclusively to the top-left scope switcher.
  - Remove `Ask Alan` from the global System Bar and render it as a floating contextual selection pill beside the selected line or cursor inside the `Files` preview (with an anchored destination chevron and a preview footer fallback when the selection scrolls out of view).

## Capabilities

### Modified Capabilities

- `alan-os-desktop-ux`: Add the top-left Namespace Switcher (Model A), centered `Alan` Dynamic Island and unified anchored Island Drawer, three-zone System Bar declutter, and retirement of the top-left `Agents Monitor` button, top-left `yield_notification` card, and centered `Agents Monitor` modal.
- `alan-gui-pro-workbench`: Rename the file-and-history browser surface from `Namespace` to `Files` with contextual floating `Ask Alan`, clarify scope-filtered Dock versus global Quick Open and global Dynamic Island invariants, and preserve `nsh-agent/0.3` control parity.
- `file-tree-native-alan-gui`: Update `Desktop commands follow the scope of the selection` so `Ask Alan` renders contextually inside the `Files` preview instead of the global System Bar while preserving mount-checked, non-redirecting draft insertion.

## Impact

- Affects `apps/alan-gui` only (`desktop/scope.rs`, `desktop/island.rs`, `desktop/namespace.rs` and `desktop/namespace/floating_ask.rs`, `desktop/menu.rs`, `desktop/mod.rs`, `desktop/layout.rs`, `desktop/surface.rs`, `desktop/agents_monitor.rs`, `palette.rs`, `shell_controls.rs`, `settings/workstation.rs`, and `lib.rs`).
- Zero new backend crates, zero `aP` or Host Command Plane wire changes, zero private databases, and zero changes to `alan9` kernel authority, Host Mount grants, or security boundaries ([ADR-0064](../../../../docs/adr/0064-file-tree-native-alan-gui-direction.md), [ADR-0068](../../../../docs/adr/0068-personal-computing-and-composable-intelligence.md), [ADR-0072](../../../../docs/adr/0072-single-instance-host-and-alan-anywhere.md), [ADR-0073](../../../../docs/adr/0073-workstation-host-personal-root-and-reverse-terminal.md)).
- Consolidates and deletes five overlapping chrome paths (`Agents Monitor` top-left capsule, top-left `yield_notification` card, centered `Agents Monitor` modal, right-side `Local VM` top-bar pill, and global top-bar `Ask Alan` selection bar) in favor of two unified surfaces.

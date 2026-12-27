//! Thin `nsh-agent/0.3` semantic coordinator for `Alan.app` (`apps/alan-gui`).
//!
//! Initializes the single root [`AgentRegistry`] + [`nsh_ui_sdk::AgentLayerStack`] via
//! [`use_agent_root`], publishes read-only `alan.session.focus` (`ADR-0066` discovery) via
//! [`use_status_parts`], registers the Channel B `alan.viewport.*` presentation controls and
//! Phase 1 baseline controls (including `confirm`-gated kernel/Host-Command-Plane operations),
//! and exposes fail-closed Channel A dispatch via [`dispatch_external_ipc_request`].

use std::collections::BTreeMap;

use nsh_core::prelude::untracked;
use nsh_ui_sdk::nsh_ui_agent::{
    ActionContext, AgentRegistry, DEFAULT_CONFIRM_TOKEN_TTL, IpcRequest, IpcResponse,
};
use nsh_ui_sdk::{
    ChannelPolicy, DisclosurePartsConfig, StatusPartsConfig, dispatch_ipc_request_with_policy,
    fail_closed_confirm_policy, use_agent_root, use_disclosure_parts, use_status_parts,
};
use serde_json::Value;

use crate::state::{Link, Store};

/// Canonical `nsh-agent/0.3` semantic control identifiers for `Alan.app`.
pub mod ids {
    /// Read-only `ADR-0066` session focus status (`project_key`, `runtime_dir`, `agent_path`, `boot_id`, `link_state`).
    pub const SESSION_FOCUS: &str = "alan.session.focus";

    // Named workstream form
    pub const RACK_WORKSTREAM_FORM_OPEN: &str = "alan.rack.workstream_form_open";
    pub const RACK_WORKSTREAM_NAME: &str = "alan.rack.workstream_name";
    pub const RACK_WORKSTREAM_SCOPE: &str = "alan.rack.workstream_scope";
    pub const RACK_WORKSTREAM_ISOLATION: &str = "alan.rack.workstream_isolation";
    pub const RACK_WORKSTREAM_CREATE: &str = "alan.rack.workstream_create";

    // Center Stage & Shell
    /// Read-only status word of the focused session.
    pub const TOPBAR_STATUS: &str = "alan.topbar.status";
    pub const STAGE_TAB: &str = "alan.stage.tab";
    pub const STAGE_DIFF_FILE: &str = "alan.stage.diff_file";
    pub const STAGE_TAPE_FILTER: &str = "alan.stage.tape_filter";
    pub const STAGE_TAPE_FRAME: &str = "alan.stage.tape_frame";
    pub const STAGE_OPEN_EDITOR: &str = "alan.stage.open_editor";
    pub const STAGE_HANDOFF: &str = "alan.stage.handoff";
    pub const STAGE_ROLLBACK: &str = "alan.stage.rollback";

    // Inspector actions
    pub const INSPECTOR_FINDER_MOUNT: &str = "alan.inspector.finder_mount";

    // Composer & Mounts
    pub const COMPOSER_DRAFT: &str = "alan.composer.draft";
    pub const COMPOSER_SUBMIT: &str = "alan.composer.submit";
    pub const COMPOSER_STEER: &str = "alan.composer.steer";
    pub const COMPOSER_INTERRUPT: &str = "alan.composer.interrupt";
    pub const COMPOSER_CONTINUE_QUEUE: &str = "alan.composer.continue_queue";
    pub const COMPOSER_SEND_POPOVER: &str = "alan.composer.send_popover";
    pub const COMPOSER_POSTURE_POPOVER: &str = "alan.composer.posture_popover";
    pub const MOUNT_PICKER_OPEN: &str = "alan.mount.picker_open";
    pub const MOUNT_PICKER_QUERY: &str = "alan.mount.picker_query";
    pub const MOUNT_CHIP_TOGGLE: &str = "alan.mount.chip_toggle";
    pub const MOUNT_CHIP_REMOVE: &str = "alan.mount.chip_remove";

    // Yield Triage
    pub const YIELD_CURRENT: &str = "alan.yield.current";
    pub const YIELD_NEXT: &str = "alan.yield.next";
    pub const YIELD_PREV: &str = "alan.yield.prev";
    pub const YIELD_INSPECT_OPEN: &str = "alan.yield.inspect_open";
    pub const YIELD_INSPECT_DETAIL: &str = "alan.yield.inspect_detail";
    pub const YIELD_JUMP: &str = "alan.yield.jump";
    pub const YIELD_ANSWER_DRAFT: &str = "alan.yield.answer_draft";
    pub const YIELD_APPROVE: &str = "alan.yield.approve";
    pub const YIELD_DENY: &str = "alan.yield.deny";
    pub const YIELD_ANSWER: &str = "alan.yield.answer";

    // Settings & Overlays
    pub const SETTINGS_OPEN: &str = "alan.settings.open";
    pub const SETTINGS_TAB: &str = "alan.settings.tab";
    pub const SETTINGS_THEME: &str = "alan.settings.theme";
    pub const SETTINGS_LAUNCH_MODE: &str = "alan.settings.launch_mode";
    pub const SETTINGS_POSTURE: &str = "alan.settings.posture";
    pub const SETTINGS_REMOTE_REACHABILITY: &str = "alan.settings.remote_reachability";
    pub const SETTINGS_REMOTE_PAIR_TOKEN: &str = "alan.settings.remote_pair_token";
    pub const SETTINGS_REMOTE_JOIN_TOKEN: &str = "alan.settings.remote_join_token";
    pub const SETTINGS_REMOTE_PEERS: &str = "alan.settings.remote_peers";
    pub const SETTINGS_COMPANION_STATUS: &str = "alan.settings.companion_status";
    pub const SETTINGS_COMPANION_TIER: &str = "alan.settings.companion_tier";
    pub const SETTINGS_COMPANION_TAKEOVER: &str = "alan.settings.companion_takeover";
    pub const SETTINGS_COMPANION_CUSTOM_APP: &str = "alan.settings.companion_custom_app";
    pub const SETTINGS_COMPANION_ALLOWLIST: &str = "alan.settings.companion_allowlist";
    pub const SETTINGS_WORKSTATION_STATUS: &str = "alan.settings.workstation_status";
    pub const SETTINGS_WORKSTATION_PLACEMENT: &str = "alan.settings.workstation_placement";
    pub const SETTINGS_WORKSTATION_SNAPSHOT_ID: &str = "alan.settings.workstation_snapshot_id";
    pub const SETTINGS_WORKSTATION_ACTIONS: &str = "alan.settings.workstation_actions";

    // Quartermaster Desktop Tile (`/mnt/package`)
    pub const QUARTERMASTER_OPEN: &str = "alan.quartermaster.open";
    pub const QUARTERMASTER_SECTION: &str = "alan.quartermaster.section";
    pub const QUARTERMASTER_FILTER: &str = "alan.quartermaster.filter";
    pub const QUARTERMASTER_MCP_JSON_INPUT: &str = "alan.quartermaster.mcp_json_input";
    pub const QUARTERMASTER_SECRET_INPUT: &str = "alan.quartermaster.secret_input";
    pub const QUARTERMASTER_INSTALL: &str = "alan.quartermaster.install";
    pub const QUARTERMASTER_BINDING: &str = "alan.quartermaster.binding";
    pub const QUARTERMASTER_UNINSTALL: &str = "alan.quartermaster.uninstall";
    pub const QUARTERMASTER_SECRET: &str = "alan.quartermaster.secret";
    pub const QUARTERMASTER_TAP: &str = "alan.quartermaster.tap";
    pub const QUARTERMASTER_REVIEW: &str = "alan.quartermaster.review";

    // Memory Desktop Tile (`/mnt/mem`)
    pub const MEMORY_OPEN: &str = "alan.memory.open";
    pub const MEMORY_DOMAIN: &str = "alan.memory.domain";
    pub const MEMORY_QUERY: &str = "alan.memory.query";
    pub const MEMORY_SELECT: &str = "alan.memory.select";
    pub const BROWSER_STATUS: &str = "alan.browser.status";
    pub const BROWSER_VIEWPORT_OPEN: &str = "alan.browser.viewport_open";
    pub const BROWSER_ACTIONS: &str = "alan.browser.actions";
    pub const PALETTE_OPEN: &str = "alan.palette.open";
    pub const PALETTE_QUERY: &str = "alan.palette.query";
    pub const OPEN_PROMPT_DIALOG: &str = "alan.open_prompt.open";
    pub const DESKTOP_SCOPE_OPEN: &str = "alan.desktop.scope_open";
    pub const DESKTOP_ISLAND_DRAWER: &str = "alan.desktop.island_drawer";
    pub const FILES_ASK_DESTINATIONS: &str = "alan.files.ask_destinations";
    pub const CONFIRM_ACTION: &str = "alan.app.confirm_action";
    pub const CONFIRM_QUIT: &str = "alan.app.confirm_quit";

    // Channel B Viewport Presentation Aliases
    pub const VIEWPORT_STAGE_TAB: &str = "alan.viewport.stage_tab";
    pub const VIEWPORT_DIFF_FILE: &str = "alan.viewport.diff_file";
    pub const VIEWPORT_TAPE_FRAME: &str = "alan.viewport.tape_frame";
    pub const VIEWPORT_COMPOSER_DRAFT: &str = "alan.viewport.composer_draft";
    pub const VIEWPORT_NAMESPACE: &str = "alan.viewport.namespace_location";
    pub const VIEWPORT_NOTICE: &str = "alan.viewport.notice";
}

/// Resolves the canonical semantic control ID for a runtime `ref` in `registry`
/// via `AgentRegistry::control_id_by_ref` (O(1) reverse index).
#[cfg(test)]
pub(crate) fn resolve_control_id(registry: &AgentRegistry, ref_id: &str) -> Option<String> {
    registry.control_id_by_ref(ref_id)
}

pub(crate) fn base_state(id: &str) -> BTreeMap<String, Value> {
    let mut map = BTreeMap::new();
    map.insert("id".to_string(), Value::String(id.to_string()));
    map
}

pub(crate) fn emit_change_if_diff(ctx: &ActionContext, key: &str, previous: Value, next: Value) {
    if previous != next {
        ctx.emit_change(key, next, previous, "agent-action");
    }
}

/// Initializes the root [`AgentRegistry`] + [`nsh_ui_sdk::AgentLayerStack`] via [`use_agent_root`],
/// publishes `alan.session.focus` (`ADR-0066`), mounts all module `use_*_parts` semantic controls,
/// installs the unified `AgentLayerStack` LIFO `Esc` cascade, and registers the Channel B
/// `alan.viewport.*` presentation controls.
pub fn install_agent_bridge(store: Store) -> AgentRegistry {
    let registry = use_agent_root();
    registry.set_two_phase_confirm(true, DEFAULT_CONFIRM_TOKEN_TTL);
    register_session_focus(store);
    controls::register_viewport_presentation_controls(&registry, store);
    install_notice_hints(&registry, store);

    // Register module-owned `use_*_parts` controls and `AgentLayerStack` overlays in deterministic
    // lowest-to-highest LIFO priority order:
    // yield_inspect -> settings -> agents_monitor -> scope_open -> palette -> open_prompt -> mount_picker -> confirm_quit.
    crate::workstream_form::register_controls(store);
    crate::canvas::register_canvas_controls(store);
    crate::tape_view::register_tape_controls(store);
    crate::inspector::register_inspector_controls(store);
    crate::register_yield_and_topbar_controls(store);
    crate::settings::register_settings_controls(store);
    crate::quartermaster::register_controls(store);
    crate::memory::register_controls(store);
    crate::browser::viewport::register_controls(store);
    register_desktop_shell_disclosures(store);
    if let Some(layers) = nsh_ui_sdk::use_layer_stack() {
        layers.register_layer(
            "alan.desktop.agents_monitor",
            store.desktop.agents_monitor,
            move |_reason| {
                store.desktop.agents_monitor.set(false);
            },
        );
        layers.register_layer(
            "alan.desktop.scope_open",
            store.desktop.scope_open,
            move |_reason| {
                store.desktop.scope_open.set(false);
            },
        );
    }
    crate::palette::register_palette_controls(store);
    crate::register_open_prompt_control(store);
    crate::palette::register_mount_picker_controls(store);
    crate::register_confirm_quit_control(store);
    crate::register_confirm_action_control(store);
    registry
}

/// Only the typed rollback event in machine/ui/events requests a hint.
/// Never interpret runtime text as a selector, arguments, or a receipt.
fn install_notice_hints(registry: &AgentRegistry, store: Store) {
    use nsh_core::prelude::{effect, signal, untracked};
    let previous = signal(None::<(String, u64, String, Option<u64>)>);
    let registry = registry.clone();
    effect(move || {
        let focus = store.focus.get();
        let current = store.instances.with(|list| {
            let i = list.iter().find(|i| Some(i.key()) == focus.as_deref())?;
            if i.link != crate::state::Link::Live
                || !i.snap_current()
                || i.snap.observed.is_none()
                || i.snap.child_issue.is_some()
            {
                return None;
            }
            Some((
                i.key().to_owned(),
                i.focus_epoch,
                i.snap.agent.clone(),
                i.snap.rollback_event,
            ))
        });
        let prior = previous.get_untracked();
        if prior == current {
            return;
        }
        previous.set(current.clone());
        // Establish a baseline on attach, reconnect and focus changes. A
        // repeated snapshot or an existing notice is not a new event.
        let Some((boot, epoch, path, Some(_))) = current else {
            return;
        };
        if !matches!(prior, Some((b, e, p, _)) if b == boot && e == epoch && p == path) {
            return;
        }
        untracked(|| {
            let view = store.focus_view();
            if view["kind"] == "agent" && view["boot_id"] == boot && view["path"] == path {
                let _ = crate::control_ipc::apply_ap_viewport_hint(
                    &registry,
                    ids::VIEWPORT_NOTICE,
                    serde_json::json!(
                        "Tape rollback does not restore files or undo external actions."
                    ),
                );
            }
        });
    });
}

/// A UI confirmation token authenticates arguments, not owner intent.
/// Keep discovery and navigation here. Automation writes use its own aP view.
pub fn dispatch_external_ipc_request(registry: &AgentRegistry, req: &IpcRequest) -> IpcResponse {
    let policy = ChannelPolicy::custom(
        |_| true,
        |id, _| {
            crate::control_ipc::is_viewport_mutable_id(id)
                || matches!(
                    id,
                    ids::STAGE_TAB
                        | ids::STAGE_DIFF_FILE
                        | ids::STAGE_TAPE_FILTER
                        | ids::STAGE_TAPE_FRAME
                        | ids::COMPOSER_DRAFT
                        | ids::PALETTE_OPEN
                        | ids::PALETTE_QUERY
                        | ids::SETTINGS_OPEN
                        | ids::SETTINGS_TAB
                        | ids::SETTINGS_THEME
                        | ids::QUARTERMASTER_OPEN
                        | ids::QUARTERMASTER_SECTION
                        | ids::QUARTERMASTER_FILTER
                        | ids::MEMORY_OPEN
                        | ids::MEMORY_DOMAIN
                        | ids::MEMORY_QUERY
                        | ids::MEMORY_SELECT
                        | ids::YIELD_NEXT
                        | ids::YIELD_PREV
                        | ids::YIELD_INSPECT_OPEN
                        | ids::YIELD_JUMP
                        | ids::DESKTOP_SCOPE_OPEN
                        | ids::DESKTOP_ISLAND_DRAWER
                        | ids::FILES_ASK_DESTINATIONS
                )
        },
    )
    .with_channel_name("control");
    dispatch_ipc_request_with_policy(registry, req, Some(&fail_closed_confirm_policy()), &policy)
}

// The Host may still serve siblings when the focused Process disappears.
fn focus_link(store: Store, focused: Option<&crate::state::Instance>) -> &'static str {
    match focused {
        Some(i) => match &i.link {
            Link::Attaching => "attaching",
            Link::Lost(_) => "lost",
            Link::Live if !i.snap_current() => "attaching",
            Link::Live if i.snap.child_issue.is_some() => "lost",
            Link::Live => "live",
        },
        None if store.is_starting_selected_project() => "starting",
        None => "unlaunched",
    }
}

fn register_desktop_shell_disclosures(store: Store) {
    let _ = use_disclosure_parts(
        DisclosurePartsConfig::new(
            ids::DESKTOP_ISLAND_DRAWER,
            "Alan Dynamic Island Drawer",
            move || untracked(|| store.desktop.agents_monitor.try_get()).unwrap_or(false),
            move |open| {
                if open {
                    store.open_agents_monitor();
                } else {
                    store.desktop.agents_monitor.set(false);
                }
                Ok(())
            },
        )
        .section("Desktop")
        .reveals(true)
        .extra_state_fn(move || {
            untracked(|| {
                let summary = store
                    .instances
                    .with(|list| crate::desktop::agents_monitor::summarize(list));
                let visual_state = match crate::desktop::island::classify_island_state(summary) {
                    crate::desktop::island::IslandVisualState::Quiet => "quiet",
                    crate::desktop::island::IslandVisualState::Active { .. } => "active",
                    crate::desktop::island::IslandVisualState::NeedsYou { .. } => "needs_you",
                };
                let mut map = base_state(ids::DESKTOP_ISLAND_DRAWER);
                map.insert("visual_state".into(), Value::String(visual_state.into()));
                map.insert("live".into(), serde_json::json!(summary.total));
                map.insert("needs_you".into(), serde_json::json!(summary.needs_you));
                map.insert("running".into(), serde_json::json!(summary.running));
                map.insert(
                    "held_or_paused".into(),
                    serde_json::json!(summary.held_or_paused),
                );
                map
            })
        }),
    );

    let _ = use_disclosure_parts(
        DisclosurePartsConfig::new(
            ids::DESKTOP_SCOPE_OPEN,
            "Namespace Switcher",
            move || untracked(|| store.desktop.scope_open.try_get()).unwrap_or(false),
            move |open| {
                if open {
                    store.desktop.menu.set(None);
                    store.desktop.agents_monitor.set(false);
                }
                store.desktop.scope_open.set(open);
                Ok(())
            },
        )
        .section("Desktop")
        .reveals(true)
        .extra_state_fn(move || {
            untracked(|| {
                let (kind, label) = crate::desktop::scope::active_scope_telemetry(store);
                let mut map = base_state(ids::DESKTOP_SCOPE_OPEN);
                map.insert("scope_kind".into(), Value::String(kind.into()));
                map.insert("scope_label".into(), Value::String(label));
                map
            })
        }),
    );
}

fn register_session_focus(store: Store) {
    let config = StatusPartsConfig::new(ids::SESSION_FOCUS, "Session Focus", move || {
        untracked(|| {
            let mut map = base_state(ids::SESSION_FOCUS);
            map.insert("view".into(), store.focus_view());
            // Report the same counts shown in the Monitor. Peers' transcript,
            // pending request details and delegation controls stay private.
            let monitor = store
                .instances
                .with(|instances| crate::desktop::agents_monitor::summarize(instances));
            map.insert(
                "monitor".into(),
                serde_json::json!({
                    "live": monitor.total,
                    "external": monitor.external,
                    "needs_you": monitor.needs_you,
                    "running": monitor.running,
                    "held_or_paused": monitor.held_or_paused,
                }),
            );
            let focused = store.focused();
            let revision = focused
                .as_ref()
                .filter(|i| {
                    i.link == Link::Live && i.snap_current() && i.snap.child_issue.is_none()
                })
                .map(|i| format!("{:016x}", i.snap.tape_hash));
            map.insert(
                "tape_revision".into(),
                revision.map_or(Value::Null, Value::String),
            );
            let project = store.focused_project();
            let project_key = project
                .as_ref()
                .map(|p| p.project_key.clone())
                .or_else(|| store.selected_project.get());
            let runtime_dir = focused
                .as_ref()
                .map(|i| i.candidate.runtime_dir.display().to_string());
            let agent_path = focused.as_ref().map(|i| i.agent_path());
            let boot_id = focused.as_ref().map(|i| i.candidate.status.boot_id.clone());
            let link_state = focus_link(store, focused.as_ref());
            map.insert(
                "project_key".into(),
                project_key.map_or(Value::Null, Value::String),
            );
            map.insert(
                "runtime_dir".into(),
                runtime_dir.map_or(Value::Null, Value::String),
            );
            map.insert(
                "agent_path".into(),
                agent_path.map_or(Value::Null, Value::String),
            );
            map.insert("boot_id".into(), boot_id.map_or(Value::Null, Value::String));
            map.insert("link_state".into(), Value::String(link_state.to_string()));
            map
        })
    })
    .section("Session")
    .text_fn(move || {
        untracked(|| {
            let focused = store.focused();
            let proj = store
                .focused_project()
                .map(|p| p.project_key)
                .unwrap_or_else(|| "none".into());
            let link_state = focus_link(store, focused.as_ref());
            let agent = focused
                .map(|i| i.agent_path())
                .unwrap_or_else(|| "unattached".into());
            vec![format!("state={link_state} project={proj} agent={agent}")]
        })
    });
    let _ = use_status_parts(config);
}

#[path = "agent_bridge_controls.rs"]
mod controls;

#[cfg(test)]
#[path = "agent_bridge_tests.rs"]
pub(crate) mod tests;

//! Dual-orientation 1U Project Rack (`RackLayout::Top` Form 3 + `RackLayout::Side` Form 4)
//! and iOS 6 split-drawer Recessed Project Bay (`render_top_rack`, `render_top_bay`,
//! `render_side_rack`, `render_side_bay`) across `Field` and `Swiss` editions.

use std::collections::HashMap;

use nsh_core::element::input;
use nsh_core::keymap::When;
use nsh_core::prelude::*;
use nsh_core::{EllipsizeMode, ScrollbarSetting};
use nsh_ui_agent::{ActionOutcome, AgentItem, OffPageDescriptor};
use nsh_ui_nsh::{
    AgentScope, ButtonParts, ButtonPartsConfig, DisclosureParts, DisclosurePartsConfig, InputParts,
    InputPartsConfig, RovingActivation, RovingFocus, RovingFocusOptions, RovingItemOptions,
    RovingMember, RovingOrientation, SelectParts, SelectPartsConfig, SwitchParts,
    SwitchPartsConfig, use_button_parts, use_disclosure_parts, use_input_parts, use_layer_stack,
    use_part, use_revealed_scope_unit, use_select_parts, use_switch_parts, with_agent_scope,
};
use serde_json::Value;

use crate::agent_bridge::{ids, record_parts_handle};
use crate::avatar::{self, AvatarRole};
use crate::cli_bridge::{ProjectRecordDto, WorkstreamDto};
use crate::components::{
    self, BtnSize, MONO, Tone, apply_font, button_sized, button_sized_view, caption, chrome_font,
    column, divider_h_inset, hex, hexa, ink, is_dark, path, row, section, small, style_edition,
};
use crate::discovery::Candidate;
use crate::model::{BranchInfo, IsolationBacking};
use crate::state::{Instance, Store, StyleEdition};
use crate::tactile::{Click, play};
use crate::{desk, hardware};

const TOP_RACK_H: f32 = 46.0;
const TOP_BLADE_MIN_W: f32 = 175.0;
const TOP_BLADE_MAX_W: f32 = 228.0;
const TOP_CARTRIDGE_W: f32 = 220.0;
const TOP_BAY_GRID_MAX_H: f32 = 230.0;
const SIDE_RACK_W: f32 = 220.0;
const SIDE_BAY_W: f32 = 260.0;
const NOTCH_UP_W: f32 = 16.0;
const NOTCH_UP_H: f32 = 8.0;
const NOTCH_LEFT_W: f32 = 8.0;
const NOTCH_LEFT_H: f32 = 16.0;
const SCRATCHPAD_TRACK_KEY: &str = "__scratchpad__";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LedKind {
    Idle,
    Running,
    Starting,
    Yield,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SlotStatus {
    label: &'static str,
    avatar_state: &'static str,
    led: LedKind,
    is_yield: bool,
    is_starting: bool,
    is_running: bool,
    is_error: bool,
    is_tty: bool,
    pid_badge: Option<String>,
}

impl SlotStatus {
    fn is_lit(&self) -> bool {
        !matches!(self.led, LedKind::Idle)
    }
}

fn yield_orange() -> Hsla {
    hex(if is_dark() { 0xf97316 } else { 0xea580c })
}

fn led_color_for_kind(kind: LedKind, dark_surface: bool) -> Hsla {
    match kind {
        LedKind::Yield => hex(if dark_surface { 0xf97316 } else { 0xea580c }),
        LedKind::Starting => hex(if dark_surface { 0xf59e0b } else { 0xd97706 }),
        LedKind::Error => hex(if dark_surface { 0xef4444 } else { 0xdc2626 }),
        LedKind::Running => hex(if dark_surface { 0x22c55e } else { 0x16a34a }),
        LedKind::Idle => hex(if dark_surface { 0x686863 } else { 0x8c8c87 }),
    }
}

fn slot_led_color(st: &SlotStatus) -> Hsla {
    led_color_for_kind(st.led, is_dark())
}

fn slot_text_color(st: &SlotStatus) -> Hsla {
    if st.is_yield {
        yield_orange()
    } else if st.is_starting {
        ink::wait()
    } else if st.is_error {
        ink::danger()
    } else if st.is_running {
        ink::run()
    } else {
        ink::faint()
    }
}

fn slot_status_from_instance(inst: &Instance) -> SlotStatus {
    let raw = inst.state_text();
    let is_tty = inst.is_tty();
    let pid_badge = inst.pid_badge();
    if !inst.snap.requests.is_empty() || raw == "needs you" {
        return SlotStatus {
            label: "yield",
            avatar_state: "needs you",
            led: LedKind::Yield,
            is_yield: true,
            is_starting: false,
            is_running: false,
            is_error: false,
            is_tty,
            pid_badge,
        };
    }
    match raw.as_str() {
        "working" | "running" => SlotStatus {
            label: "running",
            avatar_state: "running",
            led: LedKind::Running,
            is_yield: false,
            is_starting: false,
            is_running: true,
            is_error: false,
            is_tty,
            pid_badge,
        },
        "attaching" | "switching" => SlotStatus {
            label: "starting…",
            avatar_state: "attaching",
            led: LedKind::Starting,
            is_yield: false,
            is_starting: true,
            is_running: false,
            is_error: false,
            is_tty,
            pid_badge,
        },
        "disconnected" => SlotStatus {
            label: "error",
            avatar_state: "paused_error",
            led: LedKind::Error,
            is_yield: false,
            is_starting: false,
            is_running: false,
            is_error: true,
            is_tty,
            pid_badge,
        },
        _ => SlotStatus {
            label: "idle",
            avatar_state: "idle",
            led: LedKind::Idle,
            is_yield: false,
            is_starting: false,
            is_running: false,
            is_error: false,
            is_tty,
            pid_badge,
        },
    }
}

fn project_slot_status(store: Store, project: &ProjectRecordDto) -> SlotStatus {
    if store.is_starting_project(&project.canonical_root_path) {
        return SlotStatus {
            label: "starting…",
            avatar_state: "attaching",
            led: LedKind::Starting,
            is_yield: false,
            is_starting: true,
            is_running: false,
            is_error: false,
            is_tty: false,
            pid_badge: None,
        };
    }
    if let Some(inst) = store.instance_for_project(project) {
        return slot_status_from_instance(&inst);
    }
    if !project.path_exists() {
        return SlotStatus {
            label: "missing",
            avatar_state: "idle",
            led: LedKind::Starting,
            is_yield: false,
            is_starting: false,
            is_running: false,
            is_error: false,
            is_tty: false,
            pid_badge: None,
        };
    }
    if project.counts.paused_error > 0 {
        SlotStatus {
            label: "error",
            avatar_state: "paused_error",
            led: LedKind::Error,
            is_yield: false,
            is_starting: false,
            is_running: false,
            is_error: true,
            is_tty: false,
            pid_badge: None,
        }
    } else {
        SlotStatus {
            label: "idle",
            avatar_state: "idle",
            led: LedKind::Idle,
            is_yield: false,
            is_starting: false,
            is_running: false,
            is_error: false,
            is_tty: false,
            pid_badge: None,
        }
    }
}

fn normalize_proc_label(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "needs you" | "paused" | "yield" => "yield",
        "working" | "running" => "running",
        "attaching" | "switching" | "starting" => "starting…",
        "disconnected" | "paused_error" | "error" => "error",
        _ => "idle",
    }
}

fn normalize_avatar_state(raw: &str) -> &'static str {
    match normalize_proc_label(raw) {
        "yield" => "needs you",
        "running" => "running",
        "starting…" => "attaching",
        "error" => "paused_error",
        _ => "idle",
    }
}

fn led_kind_from_proc(raw: &str) -> LedKind {
    match normalize_proc_label(raw) {
        "yield" => LedKind::Yield,
        "running" => LedKind::Running,
        "starting…" => LedKind::Starting,
        "error" => LedKind::Error,
        _ => LedKind::Idle,
    }
}

fn compact_isolation_tag(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "worktree" | "git_worktree" | "git-worktree" | "cow" | "native_cow" | "clonefile"
        | "ficlone" | "isolated_cow" | "isolated" => "CoW".into(),
        "shared_queue" | "shared" | "rw" | "read_write" => "Shared".into(),
        "read_only" | "read-only" | "ro" | "" => "RO".into(),
        _ => raw.trim().to_string(),
    }
}

fn workstream_isolation_badge(ws: &WorkstreamDto, branches: &[BranchInfo]) -> (String, bool) {
    let tag = compact_isolation_tag(&ws.write_mode);
    if tag == "CoW" {
        let branch_fallback = branches.iter().any(|b| {
            (b.name == ws.name || (ws.worktree_ref.is_some() && b.workspace_ref == ws.worktree_ref))
                && b.backing_kind == Some(IsolationBacking::GitWorktree)
        });
        let ref_fallback = ws.worktree_ref.as_deref().is_some_and(|r| {
            let lower = r.to_ascii_lowercase();
            lower.contains("git-worktree") || lower.contains("git_worktree")
        });
        return (tag, branch_fallback || ref_fallback);
    }
    (tag, false)
}

fn process_isolation_badge(raw: &str) -> (String, bool) {
    let tag = compact_isolation_tag(raw);
    let lower = raw.trim().to_ascii_lowercase();
    let fallback = IsolationBacking::parse(raw) == Some(IsolationBacking::GitWorktree)
        || lower.contains("git-worktree")
        || lower.contains("git_worktree");
    (tag, fallback)
}

fn is_field() -> bool {
    style_edition() == StyleEdition::Field
}

fn format_slot_number(index: usize) -> String {
    let n = index + 1;
    if n <= 99 {
        format!("{n:02}")
    } else {
        format!("{n}")
    }
}

fn format_bay_title(name: &str, slot_index: Option<usize>) -> String {
    let upper = name.trim().to_ascii_uppercase();
    match slot_index {
        Some(idx) => format!("{upper} · BAY {}", format_slot_number(idx)),
        None => format!("{upper} · BAY"),
    }
}

fn clamp_notch_offset(center: f32, container_extent: f32, notch_span: f32) -> f32 {
    let min_center = notch_span * 0.5 + 12.0;
    let max_center = (container_extent - notch_span * 0.5 - 12.0).max(min_center);
    center.clamp(min_center, max_center)
}

#[derive(Clone, Copy)]
struct BayPalette {
    bay_bg: Hsla,
    card_bg: Hsla,
    card_hover: Hsla,
    card_active: Hsla,
    well_bg: Hsla,
    line: Hsla,
    line_strong: Hsla,
    rim: Hsla,
    fg: Hsla,
    fg_muted: Hsla,
    fg_faint: Hsla,
    focus_rim: Hsla,
    root_ring: Hsla,
    primary_bg: Hsla,
    primary_fg: Hsla,
}

fn bay_palette() -> BayPalette {
    let dark = is_dark();
    let field = is_field();
    BayPalette {
        bay_bg: hex(match (field, dark) {
            (true, false) => 0x121316,
            (true, true) => 0x09090b,
            (false, false) => 0x16171b,
            (false, true) => 0x0b0c0f,
        }),
        card_bg: hex(match (field, dark) {
            (true, false) => 0x1c1d22,
            (true, true) => 0x15161a,
            (false, false) => 0x1e2026,
            (false, true) => 0x16181d,
        }),
        card_hover: hex(match (field, dark) {
            (true, false) => 0x24262c,
            (true, true) => 0x1d1f25,
            (false, false) => 0x262931,
            (false, true) => 0x1e2128,
        }),
        card_active: hex(match (field, dark) {
            (true, false) => 0x22242a,
            (true, true) => 0x1b1d23,
            (false, false) => 0x222530,
            (false, true) => 0x1a1d27,
        }),
        well_bg: hex(if dark { 0x060709 } else { 0x0c0d10 }),
        line: hexa(0xffffff1a),
        line_strong: hexa(0xffffff32),
        rim: hexa(if dark { 0xffffff22 } else { 0xffffff28 }),
        fg: hex(0xf4f4f2),
        fg_muted: hex(0xa8a8a3),
        fg_faint: hex(0x8c8c87),
        focus_rim: hex(if field { 0xff5722 } else { 0x4d7cfe }),
        root_ring: hex(0x22c55e),
        primary_bg: hex(if field { 0xff5722 } else { 0x2557e8 }),
        primary_fg: hex(0xffffff),
    }
}

fn shadow_layer(x: f32, y: f32, blur: f32, spread: f32, color: u32, inset: bool) -> BoxShadow {
    BoxShadow {
        offset_x: Points(x),
        offset_y: Points(y),
        blur: Points(blur),
        spread: Points(spread),
        color: hexa(color).into(),
        inset,
    }
}

fn field_blade_shadow(active: bool) -> Vec<BoxShadow> {
    if !is_field() {
        return Vec::new();
    }
    let dark = is_dark();
    if active {
        vec![
            shadow_layer(
                0.0,
                1.0,
                0.0,
                0.0,
                if dark { 0xffffff1c } else { 0xffffffb8 },
                true,
            ),
            shadow_layer(
                0.0,
                1.0,
                3.0,
                0.0,
                if dark { 0x0000004c } else { 0x00000016 },
                false,
            ),
        ]
    } else {
        vec![shadow_layer(
            0.0,
            1.0,
            0.0,
            0.0,
            if dark { 0xffffff0e } else { 0xffffff68 },
            true,
        )]
    }
}

fn bay_recessed_shadow(top_bay: bool) -> Vec<BoxShadow> {
    if !is_field() {
        return Vec::new();
    }
    if top_bay {
        vec![
            shadow_layer(0.0, 5.0, 12.0, -2.0, 0x00000066, true),
            shadow_layer(0.0, -1.0, 0.0, 0.0, 0xffffff0a, true),
        ]
    } else {
        vec![
            shadow_layer(5.0, 0.0, 12.0, -2.0, 0x00000066, true),
            shadow_layer(-1.0, 0.0, 0.0, 0.0, 0xffffff0a, true),
        ]
    }
}

fn bay_card_shadow(focused: bool) -> Vec<BoxShadow> {
    if !is_field() {
        return Vec::new();
    }
    let top_chamfer = if focused { 0xffffff22 } else { 0xffffff12 };
    vec![
        shadow_layer(0.0, 1.0, 0.0, 0.0, top_chamfer, true),
        shadow_layer(0.0, 1.0, 3.0, 0.0, 0x00000044, false),
    ]
}

fn rack_screw_pair(vertical: bool) -> View {
    if !is_field() {
        return view();
    }
    if vertical {
        column()
            .gap(px(14.0))
            .items_center()
            .justify_center()
            .child(hardware::rack_screw(6.0))
            .child(hardware::rack_screw(6.0))
    } else {
        row()
            .gap(px(5.0))
            .items_center()
            .child(hardware::rack_screw(6.0))
            .child(hardware::rack_screw(6.0))
    }
}

#[derive(Clone, Copy)]
struct BladeFrame {
    origin: f32,
    extent: f32,
    scrolled: bool,
}

#[derive(Clone, Copy)]
struct RackTracker {
    top_notch_x: Signal<f32>,
    side_notch_y: Signal<f32>,
    top_scroll_origin_x: Stored<f32>,
    top_scroll_offset_x: Stored<f32>,
    top_rack_width: Stored<f32>,
    top_blades: Stored<HashMap<String, BladeFrame>>,
    side_scroll_origin_y: Stored<f32>,
    side_scroll_offset_y: Stored<f32>,
    side_rack_height: Stored<f32>,
    side_blades: Stored<HashMap<String, BladeFrame>>,
}

thread_local! {
    static RACK_TRACKER: std::cell::RefCell<Option<RackTracker>> = const { std::cell::RefCell::new(None) };
}

fn workstream_form_off_page() -> Vec<OffPageDescriptor> {
    vec![
        OffPageDescriptor::new("input")
            .id(ids::RACK_WORKSTREAM_NAME)
            .label("Workstream Name")
            .section("Project Rack")
            .reveal_by(ids::RACK_BAY_OPEN, true)
            .reveal_by(ids::RACK_WORKSTREAM_FORM_OPEN, true)
            .actions(["setValue", "clear"]),
        OffPageDescriptor::new("input")
            .id(ids::RACK_WORKSTREAM_SCOPE)
            .label("Workstream Scope")
            .section("Project Rack")
            .reveal_by(ids::RACK_BAY_OPEN, true)
            .reveal_by(ids::RACK_WORKSTREAM_FORM_OPEN, true)
            .actions(["setValue", "clear"]),
        OffPageDescriptor::new("select")
            .id(ids::RACK_WORKSTREAM_ISOLATION)
            .label("Workstream Isolation")
            .section("Project Rack")
            .reveal_by(ids::RACK_BAY_OPEN, true)
            .reveal_by(ids::RACK_WORKSTREAM_FORM_OPEN, true)
            .closed(true)
            .items(vec![
                AgentItem::new("read-only", "Read-Only"),
                AgentItem::new("shared-queue", "Shared"),
                AgentItem::new("worktree", "Isolated (CoW)"),
            ])
            .actions(["setValue"]),
        OffPageDescriptor::new("button")
            .id(ids::RACK_WORKSTREAM_CREATE)
            .label("Create Workstream")
            .section("Project Rack")
            .reveal_by(ids::RACK_BAY_OPEN, true)
            .reveal_by(ids::RACK_WORKSTREAM_FORM_OPEN, true)
            .confirm("Create a new Alan workstream?")
            .actions(["press"]),
    ]
}

fn submit_workstream_from_store(store: Store) -> Result<(), String> {
    if store.cli_busy.get_untracked() {
        return Ok(());
    }
    let Some(p) = store.focused_project() else {
        return Err("no focused project".to_string());
    };
    let name = store.workstream_name.get_untracked();
    let scope = store.workstream_scope.get_untracked();
    if name.trim().is_empty() || scope.trim().is_empty() {
        store
            .toast
            .set(Some(("Enter workstream name and scope".into(), false)));
        return Err("workstream name and scope are required".to_string());
    }
    play(Click::Confirm);
    let submitted_name = name.clone();
    let submitted_scope = scope.clone();
    store.create_workstream(
        p.canonical_root_path,
        name,
        scope,
        store.workstream_persistence.get_untracked().to_string(),
        store.workstream_write_mode.get_untracked().to_string(),
        move || {
            if store.workstream_name.get_untracked() == submitted_name {
                store.workstream_name.set(String::new());
            }
            if store.workstream_scope.get_untracked() == submitted_scope {
                store.workstream_scope.set(String::new());
            }
        },
    );
    Ok(())
}

/// Registers Project Rack & Project Bay semantic parts, the unpinned `rack_bay` dismissal
/// layer on `AgentLayerStack`, and `use_revealed_scope_unit` scopes for Project Bay and `+ New Workstream`.
pub(crate) fn register_rack_controls(store: Store) {
    effect(move || {
        let unpinned = store.rack_bay_open.get() && !store.rack_bay_pinned.get();
        store.rack_bay_unpinned_open.set(unpinned);
    });
    if let Some(layers) = use_layer_stack() {
        layers.register_layer(
            "alan.layer.rack_bay_unpinned",
            store.rack_bay_unpinned_open,
            move |_reason| {
                store.close_rack_bay();
            },
        );
    }

    let rack_layout = use_select_parts(
        SelectPartsConfig::from_choice(
            ids::RACK_LAYOUT,
            "Rack Layout",
            store.rack_layout,
            move |next| {
                store.rack_layout.set(next);
                store.persist_prefs();
                Ok(())
            },
        )
        .section("Project Rack"),
    );
    record_parts_handle(rack_layout.handle());

    let rack_project = use_select_parts(
        SelectPartsConfig::new(
            ids::RACK_PROJECT,
            "Active Project",
            Vec::new(),
            move || untracked(|| store.selected_project.try_get()).flatten(),
            move |raw| {
                let exists = untracked(|| {
                    store
                        .projects
                        .with(|ps| ps.iter().any(|p| p.project_key == raw))
                });
                if !exists {
                    return Err(format!("unknown project `{raw}`"));
                }
                store.select_project(raw);
                Ok(())
            },
        )
        .items_fn(move || {
            untracked(|| store.projects.try_get())
                .unwrap_or_default()
                .into_iter()
                .map(|p| AgentItem::new(p.project_key.clone(), p.display_name()))
                .collect()
        })
        .section("Project Rack"),
    );
    record_parts_handle(rack_project.handle());

    let bay_pinned = use_switch_parts(
        SwitchPartsConfig::new(
            ids::RACK_BAY_PINNED,
            "Pin Project Bay",
            move || untracked(|| store.rack_bay_pinned.try_get()).unwrap_or(false),
            move |pinned| {
                store.rack_bay_pinned.set(pinned);
                if pinned {
                    store.open_rack_bay();
                } else {
                    store
                        .rack_bay_unpinned_open
                        .set(store.rack_bay_open.get_untracked());
                }
                play(Click::Toggle);
                Ok(())
            },
        )
        .section("Project Rack"),
    );
    record_parts_handle(bay_pinned.handle());

    let scratchpad = use_button_parts(
        ButtonPartsConfig::new(ids::RACK_SCRATCHPAD, "New Quick Chat", move || {
            play(Click::Crisp);
            store.open_scratchpad();
            Ok(())
        })
        .section("Project Rack"),
    );
    record_parts_handle(scratchpad.handle());

    let open_project = use_button_parts(
        ButtonPartsConfig::new(ids::RACK_OPEN_PROJECT, "Open Project Folder", move || {
            store.pick_project();
            Ok(())
        })
        .section("Project Rack"),
    );
    record_parts_handle(open_project.handle());

    let mut bay_off_page = vec![
        OffPageDescriptor::new("select")
            .id(ids::RACK_AGENT_FOCUS)
            .label("Focused Agent")
            .section("Project Rack")
            .actions(["setValue"]),
        OffPageDescriptor::new("disclosure")
            .id(ids::RACK_WORKSTREAM_FORM_OPEN)
            .label("New Workstream Form")
            .section("Project Rack")
            .reveals(true)
            .actions(["setOpen"]),
    ];
    bay_off_page.extend(workstream_form_off_page());

    let bay_open = use_disclosure_parts(
        DisclosurePartsConfig::new(
            ids::RACK_BAY_OPEN,
            "Project Bay",
            move || untracked(|| store.rack_bay_open.try_get()).unwrap_or(false),
            move |open| {
                if open {
                    store.open_rack_bay();
                } else {
                    store.close_rack_bay();
                }
                Ok(())
            },
        )
        .section("Project Rack")
        .reveals(true)
        .off_page(bay_off_page),
    );
    record_parts_handle(bay_open.handle());

    use_revealed_scope_unit(
        move || store.rack_bay_open.get(),
        move || {
            let agent_focus = use_select_parts(
                SelectPartsConfig::new(
                    ids::RACK_AGENT_FOCUS,
                    "Focused Agent",
                    Vec::new(),
                    move || {
                        untracked(|| store.focused())
                            .map(|i| bay_agent_id(i.key(), &i.agent_path()))
                    },
                    move |raw| {
                        let cartridges = untracked(|| bay_cartridges(store));
                        let Some((key, agent_path)) = resolve_bay_agent_choice(&cartridges, raw)
                        else {
                            return Err(format!("unknown agent `{raw}` in active Project Bay"));
                        };
                        store.focus_agent_from_bay(&key, agent_path);
                        Ok(())
                    },
                )
                .items_fn(move || {
                    untracked(|| bay_cartridges(store))
                        .into_iter()
                        .filter_map(|c| match c.kind {
                            CartridgeKind::Root {
                                live_key: Some(live_key),
                                agent_path,
                                ..
                            }
                            | CartridgeKind::Process {
                                live_key,
                                agent_path,
                                ..
                            } => Some(AgentItem::new(
                                bay_agent_id(&live_key, &agent_path),
                                c.title,
                            )),
                            CartridgeKind::Root { live_key: None, .. }
                            | CartridgeKind::Workstream { .. } => None,
                        })
                        .collect()
                })
                .section("Project Rack")
                .reveal_by(ids::RACK_BAY_OPEN, true),
            );
            record_parts_handle(agent_focus.handle());

            let ws_form_open = use_disclosure_parts(
                DisclosurePartsConfig::new(
                    ids::RACK_WORKSTREAM_FORM_OPEN,
                    "New Workstream Form",
                    move || untracked(|| store.workstream_form_open.try_get()).unwrap_or(false),
                    move |open| {
                        store.workstream_form_open.set(open);
                        Ok(())
                    },
                )
                .section("Project Rack")
                .reveal_by(ids::RACK_BAY_OPEN, true)
                .reveals(true)
                .off_page(workstream_form_off_page()),
            );
            record_parts_handle(ws_form_open.handle());

            use_revealed_scope_unit(
                move || store.workstream_form_open.get(),
                move || {
                    with_agent_scope(
                        AgentScope::new().reveal_by(ids::RACK_BAY_OPEN, true),
                        move || {
                            let ws_name = use_input_parts(
                                InputPartsConfig::new(
                                    ids::RACK_WORKSTREAM_NAME,
                                    "Workstream Name",
                                    move || {
                                        untracked(|| store.workstream_name.try_get())
                                            .unwrap_or_default()
                                    },
                                    move |next| {
                                        store.workstream_name.set(next.to_string());
                                        Ok(())
                                    },
                                )
                                .section("Project Rack")
                                .reveal_by(ids::RACK_WORKSTREAM_FORM_OPEN, true)
                                .on_clear(move || {
                                    store.workstream_name.set(String::new());
                                    Ok(())
                                }),
                            );
                            record_parts_handle(ws_name.handle());

                            let ws_scope = use_input_parts(
                                InputPartsConfig::new(
                                    ids::RACK_WORKSTREAM_SCOPE,
                                    "Workstream Scope",
                                    move || {
                                        untracked(|| store.workstream_scope.try_get())
                                            .unwrap_or_default()
                                    },
                                    move |next| {
                                        store.workstream_scope.set(next.to_string());
                                        Ok(())
                                    },
                                )
                                .section("Project Rack")
                                .reveal_by(ids::RACK_WORKSTREAM_FORM_OPEN, true)
                                .on_clear(move || {
                                    store.workstream_scope.set(String::new());
                                    Ok(())
                                }),
                            );
                            record_parts_handle(ws_scope.handle());

                            let ws_iso = use_select_parts(
                                SelectPartsConfig::new(
                                    ids::RACK_WORKSTREAM_ISOLATION,
                                    "Workstream Isolation",
                                    vec![
                                        AgentItem::new("read-only", "Read-Only"),
                                        AgentItem::new("shared-queue", "Shared"),
                                        AgentItem::new("worktree", "Isolated (CoW)"),
                                    ],
                                    move || {
                                        Some(
                                            untracked(|| store.workstream_write_mode.try_get())
                                                .unwrap_or("read-only")
                                                .to_string(),
                                        )
                                    },
                                    move |raw| {
                                        let next = match raw.trim().to_ascii_lowercase().as_str() {
                                            "read-only" | "read_only" | "ro" => "read-only",
                                            "shared-queue" | "shared_queue" | "shared" => {
                                                "shared-queue"
                                            }
                                            "worktree" | "cow" | "isolated" | "isolated-cow" => {
                                                "worktree"
                                            }
                                            _ => {
                                                return Err(format!(
                                                    "unknown workstream isolation `{raw}`"
                                                ));
                                            }
                                        };
                                        store.workstream_write_mode.set(next);
                                        Ok(())
                                    },
                                )
                                .section("Project Rack")
                                .reveal_by(ids::RACK_WORKSTREAM_FORM_OPEN, true),
                            );
                            record_parts_handle(ws_iso.handle());

                            let ws_create = use_button_parts(
                                ButtonPartsConfig::with_args(
                                    ids::RACK_WORKSTREAM_CREATE,
                                    "Create Workstream",
                                    move |_ctx, args| {
                                        let Some(Value::Object(obj)) = args.first() else {
                                            return ActionOutcome::Error(
                                                "confirmed workstream creation requires `{ project_key, name, scope, persistence, write_mode }`"
                                                    .into(),
                                            );
                                        };
                                        let non_empty = |k: &str| {
                                            obj.get(k)
                                                .and_then(Value::as_str)
                                                .map(str::trim)
                                                .filter(|s| !s.is_empty())
                                        };
                                        let Some(project_key) = non_empty("project_key") else {
                                            return ActionOutcome::Error(
                                                "workstream `project_key` is required".into(),
                                            );
                                        };
                                        let Some(name) = non_empty("name") else {
                                            return ActionOutcome::Error(
                                                "workstream `name` is required".into(),
                                            );
                                        };
                                        let Some(scope) = non_empty("scope") else {
                                            return ActionOutcome::Error(
                                                "workstream `scope` is required".into(),
                                            );
                                        };
                                        let persistence = match non_empty("persistence") {
                                            Some(p @ ("persistent" | "ephemeral")) => p,
                                            _ => {
                                                return ActionOutcome::Error(
                                                    "workstream `persistence` must be `persistent` or `ephemeral`"
                                                        .into(),
                                                );
                                            }
                                        };
                                        let write_mode = match non_empty("write_mode") {
                                            Some(
                                                w @ ("read-only" | "shared-queue" | "worktree"),
                                            ) => w,
                                            _ => {
                                                return ActionOutcome::Error(
                                                    "workstream `write_mode` must be `read-only`, `shared-queue`, or `worktree`"
                                                        .into(),
                                                );
                                            }
                                        };
                                        let Some(project) = untracked(|| {
                                            store.projects.with(|list| {
                                                list.iter()
                                                    .find(|p| p.project_key == project_key)
                                                    .cloned()
                                            })
                                        }) else {
                                            return ActionOutcome::Error(format!(
                                                "project `{project_key}` not found"
                                            ));
                                        };
                                        store.create_workstream(
                                            project.canonical_root_path,
                                            name.to_string(),
                                            scope.to_string(),
                                            persistence.to_string(),
                                            write_mode.to_string(),
                                            || {},
                                        );
                                        ActionOutcome::Ok
                                    },
                                )
                                .section("Project Rack")
                                .reveal_by(ids::RACK_WORKSTREAM_FORM_OPEN, true)
                                .confirm("Create a new Alan workstream?")
                                .on_ui_press(move || submit_workstream_from_store(store)),
                            );
                            record_parts_handle(ws_create.handle());
                        },
                    );
                },
            );
        },
    );
}

fn rack_tracker() -> RackTracker {
    RACK_TRACKER.with(|cell| {
        if let Some(t) = *cell.borrow() {
            return t;
        }
        let t = Owner::detached().run(|| RackTracker {
            top_notch_x: signal(112.0),
            side_notch_y: signal(68.0),
            top_scroll_origin_x: stored(24.0),
            top_scroll_offset_x: stored(0.0),
            top_rack_width: stored(960.0),
            top_blades: stored(HashMap::new()),
            side_scroll_origin_y: stored(38.0),
            side_scroll_offset_y: stored(0.0),
            side_rack_height: stored(640.0),
            side_blades: stored(HashMap::new()),
        });
        *cell.borrow_mut() = Some(t);
        t
    })
}

fn active_rack_key(store: Store) -> Option<String> {
    if let Some(p) = store.focused_project() {
        return Some(p.project_key);
    }
    store.focused().map(|i| {
        if i.is_scratchpad() {
            SCRATCHPAD_TRACK_KEY.to_string()
        } else {
            i.key().to_string()
        }
    })
}

fn active_rack_key_untracked(store: Store) -> Option<String> {
    if let Some(pk) = store.selected_project.get_untracked() {
        let matched = store
            .projects
            .with_untracked(|ps| ps.iter().any(|p| p.project_key == pk));
        if matched {
            return Some(pk);
        }
    }
    let focus_key = store.focus.get_untracked()?;
    let inst = store
        .instances
        .with_untracked(|list| list.iter().find(|i| i.key() == focus_key).cloned())?;
    if let Some(dir) = inst.project_dir.as_deref()
        && let Some(pk) = store.projects.with_untracked(|ps| {
            ps.iter()
                .find(|p| crate::state::same_dir(&p.canonical_root_path, dir))
                .map(|p| p.project_key.clone())
        })
    {
        return Some(pk);
    }
    if inst.is_scratchpad() {
        Some(SCRATCHPAD_TRACK_KEY.to_string())
    } else {
        Some(inst.key().to_string())
    }
}

fn recompute_top_notch(tracker: RackTracker, active_key: Option<&str>) {
    let Some(key) = active_key else {
        return;
    };
    let frame = tracker.top_blades.with(|m| m.get(key).copied());
    if let Some(f) = frame {
        let scroll_origin = tracker.top_scroll_origin_x.with(|v| *v);
        let scroll_off = tracker.top_scroll_offset_x.with(|v| *v);
        let rack_w = tracker.top_rack_width.with(|v| *v);
        let raw_center = if f.scrolled {
            scroll_origin + f.origin + f.extent * 0.5 - scroll_off
        } else {
            f.origin + f.extent * 0.5
        };
        let clamped = clamp_notch_offset(raw_center, rack_w, NOTCH_UP_W);
        if (tracker.top_notch_x.get_untracked() - clamped).abs() > 0.5 {
            tracker.top_notch_x.set(clamped);
        }
    }
}

fn recompute_side_notch(tracker: RackTracker, active_key: Option<&str>) {
    let Some(key) = active_key else {
        return;
    };
    let frame = tracker.side_blades.with(|m| m.get(key).copied());
    if let Some(f) = frame {
        let scroll_origin = tracker.side_scroll_origin_y.with(|v| *v);
        let scroll_off = tracker.side_scroll_offset_y.with(|v| *v);
        let rack_h = tracker.side_rack_height.with(|v| *v);
        let raw_center = if f.scrolled {
            scroll_origin + f.origin + f.extent * 0.5 - scroll_off
        } else {
            f.origin + f.extent * 0.5
        };
        let clamped = clamp_notch_offset(raw_center, rack_h, NOTCH_LEFT_H);
        if (tracker.side_notch_y.get_untracked() - clamped).abs() > 0.5 {
            tracker.side_notch_y.set(clamped);
        }
    }
}

fn project_is_active(store: Store, pk: &str) -> bool {
    if let Some(inst) = store.focused() {
        return store.projects.with(|ps| {
            ps.iter().find(|p| p.project_key == pk).is_some_and(|p| {
                inst.project_dir
                    .as_deref()
                    .is_some_and(|d| crate::state::same_dir(&p.canonical_root_path, d))
            })
        });
    }
    store.selected_project.get().as_deref() == Some(pk)
}

fn project_is_active_untracked(store: Store, pk: &str) -> bool {
    if let Some(focus_key) = store.focus.get_untracked()
        && let Some(inst) = store
            .instances
            .with_untracked(|list| list.iter().find(|i| i.key() == focus_key).cloned())
    {
        return store.projects.with_untracked(|ps| {
            ps.iter().find(|p| p.project_key == pk).is_some_and(|p| {
                inst.project_dir
                    .as_deref()
                    .is_some_and(|d| crate::state::same_dir(&p.canonical_root_path, d))
            })
        });
    }
    store.selected_project.get_untracked().as_deref() == Some(pk)
}

fn unbound_tty_instances(store: Store) -> Vec<Instance> {
    let bound_dirs: Vec<_> = store
        .projects
        .with(|list| list.iter().map(|p| p.canonical_root_path.clone()).collect());
    store.instances.with(|list| {
        list.iter()
            .filter(|inst| {
                !inst.ephemeral
                    && inst.is_tty()
                    && !inst.project_dir.as_deref().is_some_and(|dir| {
                        bound_dirs.iter().any(|b| crate::state::same_dir(b, dir))
                    })
            })
            .cloned()
            .collect()
    })
}

fn micro_badge(value: impl IntoReactive<SharedString>) -> View {
    view()
        .px(px(4.5))
        .py(px(0.5))
        .rounded(px(3.5))
        .border_1()
        .border_color(ink::line())
        .bg(ink::well())
        .flex_shrink_0()
        .child(
            text(value)
                .font_family(MONO)
                .tabular_nums()
                .text_size(px(9.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(ink::muted()),
        )
}

fn muted_count_badge(value: impl IntoReactive<SharedString>) -> View {
    view()
        .px(px(4.5))
        .py(px(0.5))
        .rounded(px(3.5))
        .border_1()
        .border_color(ink::line())
        .bg(ink::well())
        .flex_shrink_0()
        .child(
            text(value)
                .font_family(MONO)
                .tabular_nums()
                .text_size(px(9.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(ink::muted()),
        )
}

fn bay_micro_tag(bay: BayPalette, value: impl IntoReactive<SharedString>, accent: bool) -> View {
    view()
        .px(px(4.5))
        .py(px(0.5))
        .rounded(px(3.5))
        .border_1()
        .border_color(if accent { bay.focus_rim } else { bay.line })
        .bg(bay.well_bg)
        .flex_shrink_0()
        .child(
            text(value)
                .font_family(MONO)
                .tabular_nums()
                .text_size(px(9.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if accent { bay.focus_rim } else { bay.fg_muted }),
        )
}

fn blade_led(
    color: impl Fn() -> Hsla + 'static,
    lit: impl Fn() -> bool + 'static,
    state_key: impl Fn() -> (bool, bool, bool, bool) + 'static,
) -> View {
    let color_rc = std::rc::Rc::new(color);
    let lit_rc = std::rc::Rc::new(lit);
    view().flex_shrink_0().child(each(
        move || vec![state_key()],
        |k: &(bool, bool, bool, bool)| *k,
        move |_, _| hardware::rack_led(color_rc(), lit_rc(), 9.0),
    ))
}

fn ws_latch_pill(
    store: Store,
    project_key: String,
    active_check: impl Fn() -> bool + 'static,
    ws_count: impl Fn() -> usize + 'static,
) -> View {
    let active_rc = std::rc::Rc::new(active_check);
    let active_for_text = active_rc.clone();
    let active_for_bg = active_rc.clone();
    let active_for_press = project_key.clone();

    view()
        .px(px(5.0))
        .py(px(1.5))
        .rounded(px(4.0))
        .border_1()
        .flex_shrink_0()
        .cursor_pointer()
        .border_color(move || {
            if active_rc() && store.rack_bay_open.get() {
                ink::line_strong()
            } else {
                ink::line()
            }
        })
        .bg(move || {
            if active_for_bg() && store.rack_bay_open.get() {
                ink::select()
            } else {
                ink::well()
            }
        })
        .hover(|s| s.bg(ink::hover()).border_color(ink::line_strong()))
        .active(|s| s.scale(0.97))
        .on_press(move || {
            if project_is_active_untracked(store, &active_for_press) {
                store.toggle_rack_bay();
            } else {
                play(Click::Toggle);
                store.select_project(&active_for_press);
                store.open_rack_bay();
            }
        })
        .child(
            text(move || {
                let n = ws_count();
                let glyph = if active_for_text() && store.rack_bay_open.get() {
                    "▴"
                } else {
                    "▾"
                };
                format!("{n} WS {glyph}")
            })
            .font_family(MONO)
            .tabular_nums()
            .text_size(px(9.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(ink::muted()),
        )
}

fn bind_roving_member(view: View, member: &RovingMember) -> View {
    let m_focus = member.clone();
    effect(move || {
        if !m_focus.is_focused() || try_os().is_none() {
            return;
        }
        for key in ["enter", "space"] {
            let m_act = m_focus.clone();
            on_key_with(
                key,
                KeyOptions {
                    when: When::NotEditing,
                    for_focus: true,
                    ..Default::default()
                },
                move |_| m_act.activate(),
            );
        }
    });
    member.bind(view)
}

fn project_blade(
    store: Store,
    item: ReadSignal<ProjectRecordDto>,
    index: ReadSignal<usize>,
    is_horizontal: bool,
    roving: Option<RovingFocus>,
) -> View {
    let tracker = rack_tracker();
    let project_key = item.get().project_key.clone();
    let select_pk = project_key.clone();
    let active_pk = project_key.clone();
    let active_bg_pk = project_key.clone();
    let active_border_pk = project_key.clone();
    let active_edge_pk = project_key.clone();
    let active_latch_pk = project_key.clone();
    let latch_pk = project_key.clone();
    let layout_pk = project_key.clone();
    let roving_key = format!("proj:{project_key}");

    let ws_count = move || {
        item.get()
            .streams
            .iter()
            .filter(|s| s.state != "archived")
            .count()
    };

    let led = blade_led(
        move || slot_led_color(&project_slot_status(store, &item.get())),
        move || project_slot_status(store, &item.get()).is_lit(),
        move || {
            let st = project_slot_status(store, &item.get());
            (st.is_yield, st.is_starting, st.is_running, st.is_error)
        },
    );

    let slot_num = text(move || format_slot_number(index.get()))
        .font_family(MONO)
        .tabular_nums()
        .text_size(px(9.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(ink::faint());

    let title = text(move || item.get().display_name())
        .text_size(px(12.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ink::text())
        .truncate()
        .flex_1()
        .min_w(px(0.0));

    let tty_badge = when(
        move || project_slot_status(store, &item.get()).is_tty,
        || micro_badge("tty"),
    );

    let inbox_badge = when(
        move || item.get().unread_inbox_count > 0,
        move || muted_count_badge(move || item.get().unread_inbox_count.to_string()),
    );

    let latch = ws_latch_pill(
        store,
        latch_pk,
        move || project_is_active(store, &active_latch_pk),
        ws_count,
    );

    let remove_pk = project_key.clone();
    let remove_name = item.get().display_name();
    let remove_btn = view()
        .px(px(4.0))
        .py(px(1.5))
        .rounded(px(4.0))
        .cursor_pointer()
        .flex_shrink_0()
        .hover(|s| s.bg(ink::hover()))
        .on_press(move || {
            play(Click::Crisp);
            store.unbind_project(remove_pk.clone(), remove_name.clone());
        })
        .child(
            text("×")
                .font_family(MONO)
                .text_size(px(11.0))
                .text_color(ink::faint()),
        );

    let latch_view = when(move || ws_count() > 0, move || latch.clone());

    let mut blade = view()
        .relative()
        .overflow_hidden()
        .rounded(px(6.0))
        .border_1()
        .border_color(move || {
            if project_is_active(store, &active_border_pk) {
                ink::line_strong()
            } else {
                ink::line()
            }
        })
        .bg(move || {
            if project_is_active(store, &active_bg_pk) {
                ink::card()
            } else {
                ink::panel()
            }
        })
        .shadow(field_blade_shadow(true))
        .transition_colors()
        .duration(110.0)
        .ease_in_out()
        .hover(|s| s.border_color(ink::line_strong()).bg(ink::card()))
        .on_layout(move |b: &Bounds<Points>| {
            if is_horizontal {
                let frame = BladeFrame {
                    origin: b.origin.x.0,
                    extent: b.size.width.0,
                    scrolled: true,
                };
                tracker.top_blades.with(|m| {
                    m.insert(layout_pk.clone(), frame);
                });
                let active = active_rack_key_untracked(store);
                recompute_top_notch(tracker, active.as_deref());
            } else {
                let frame = BladeFrame {
                    origin: b.origin.y.0,
                    extent: b.size.height.0,
                    scrolled: true,
                };
                tracker.side_blades.with(|m| {
                    m.insert(layout_pk.clone(), frame);
                });
                let active = active_rack_key_untracked(store);
                recompute_side_notch(tracker, active.as_deref());
            }
        });

    if is_horizontal {
        let active_edge = when(
            move || project_is_active(store, &active_edge_pk),
            || {
                view()
                    .absolute()
                    .bottom(px(0.0))
                    .left(px(8.0))
                    .right(px(8.0))
                    .h(px(2.0))
                    .rounded(px(1.0))
                    .bg(if is_field() {
                        ink::klein()
                    } else {
                        components::indicator_accent()
                    })
            },
        );
        let select_hit = row()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .gap(px(5.0))
            .items_center()
            .cursor_pointer()
            .on_press(move || {
                if !project_is_active_untracked(store, &select_pk) {
                    play(Click::Crisp);
                }
                store.select_project_from_rack(&select_pk);
            })
            .child(led)
            .child(slot_num)
            .child(title)
            .child(tty_badge)
            .child(inbox_badge);
        blade = blade
            .min_w(px(TOP_BLADE_MIN_W))
            .max_w(px(TOP_BLADE_MAX_W))
            .h(px(34.0))
            .px(px(8.0))
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .child(select_hit)
            .child(latch_view)
            .child(remove_btn)
            .child(active_edge);
    } else {
        let active_edge = when(
            move || project_is_active(store, &active_edge_pk),
            || {
                view()
                    .absolute()
                    .left(px(0.0))
                    .top(px(6.0))
                    .bottom(px(6.0))
                    .w(px(2.5))
                    .rounded(px(1.25))
                    .bg(if is_field() {
                        ink::klein()
                    } else {
                        components::indicator_accent()
                    })
            },
        );
        let select_hit = column()
            .flex_1()
            .min_w(px(0.0))
            .gap(px(3.0))
            .cursor_pointer()
            .on_press(move || {
                if !project_is_active_untracked(store, &select_pk) {
                    play(Click::Crisp);
                }
                store.select_project_from_rack(&select_pk);
            })
            .child(
                row()
                    .gap(px(4.5))
                    .items_center()
                    .child(slot_num)
                    .child(title)
                    .child(tty_badge)
                    .child(inbox_badge),
            )
            .child(
                row().gap(px(5.0)).items_center().child(led).child(
                    text(move || project_slot_status(store, &item.get()).label)
                        .font_family(MONO)
                        .text_size(px(10.0))
                        .text_color(move || {
                            slot_text_color(&project_slot_status(store, &item.get()))
                        }),
                ),
            );
        blade = blade
            .w_full()
            .h(px(48.0))
            .flex_shrink_0()
            .px(px(9.0))
            .py(px(6.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .child(active_edge)
            .child(select_hit)
            .child(latch_view)
            .child(remove_btn);
    }

    if let Some(rf) = roving {
        let act_pk = project_key.clone();
        let cur_pk = active_pk.clone();
        let member = rf.register(
            roving_key,
            element_ref(),
            RovingItemOptions::new()
                .current(move || project_is_active(store, &cur_pk))
                .on_activate(move || {
                    if !project_is_active_untracked(store, &act_pk) {
                        play(Click::Crisp);
                    }
                    store.select_project_from_rack(&act_pk);
                }),
        );
        blade = bind_roving_member(blade, &member);
    }

    blade
}

fn unbound_instance_selected(store: Store, k: &str) -> bool {
    store.focused_project().is_none() && store.focus.get().as_deref() == Some(k)
}

fn unbound_instance_selected_untracked(store: Store, k: &str) -> bool {
    store.focus.get_untracked().as_deref() == Some(k) && store.focused_project().is_none()
}

fn unbound_tty_blades(
    store: Store,
    is_horizontal: bool,
    roving: Option<RovingFocus>,
) -> impl IntoElement {
    let tracker = rack_tracker();
    when(
        move || !unbound_tty_instances(store).is_empty() || !store.candidates.with(Vec::is_empty),
        move || {
            let roving = roving.clone();
            let attached_tty = each(
                move || unbound_tty_instances(store),
                |i: &Instance| i.key().to_string(),
                move |item, _| {
                    let key = item.get().key().to_string();
                    let click_key = key.clone();
                    let act_key = key.clone();
                    let cur_key = key.clone();
                    let roving_key = format!("tty:{key}");
                    let active_bg_key = key.clone();
                    let active_border_key = key.clone();
                    let layout_key = key.clone();

                    let led = blade_led(
                        move || slot_led_color(&slot_status_from_instance(&item.get())),
                        move || slot_status_from_instance(&item.get()).is_lit(),
                        move || {
                            let st = slot_status_from_instance(&item.get());
                            (st.is_yield, st.is_starting, st.is_running, st.is_error)
                        },
                    );

                    let mut blade = view()
                        .relative()
                        .overflow_hidden()
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(move || {
                            if unbound_instance_selected(store, &active_border_key) {
                                ink::line_strong()
                            } else {
                                ink::line()
                            }
                        })
                        .bg(move || {
                            if unbound_instance_selected(store, &active_bg_key) {
                                ink::card()
                            } else {
                                ink::panel()
                            }
                        })
                        .shadow(field_blade_shadow(true))
                        .cursor_pointer()
                        .hover(|s| s.border_color(ink::line_strong()).bg(ink::card()))
                        .active(|s| s.scale(0.99))
                        .on_press(move || {
                            if unbound_instance_selected_untracked(store, &click_key) {
                                store.toggle_rack_bay();
                            } else {
                                play(Click::Crisp);
                                store.select_instance(&click_key);
                                if !store.rack_bay_pinned.get_untracked() {
                                    store.close_rack_bay();
                                }
                            }
                        })
                        .on_layout(move |b: &Bounds<Points>| {
                            let frame = BladeFrame {
                                origin: if is_horizontal {
                                    b.origin.x.0
                                } else {
                                    b.origin.y.0
                                },
                                extent: if is_horizontal {
                                    b.size.width.0
                                } else {
                                    b.size.height.0
                                },
                                scrolled: true,
                            };
                            if is_horizontal {
                                tracker.top_blades.with(|m| {
                                    m.insert(layout_key.clone(), frame);
                                });
                            } else {
                                tracker.side_blades.with(|m| {
                                    m.insert(layout_key.clone(), frame);
                                });
                            }
                        });

                    if is_horizontal {
                        blade = blade
                            .min_w(px(148.0))
                            .max_w(px(200.0))
                            .h(px(34.0))
                            .px(px(8.0))
                            .flex_shrink_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(5.0))
                            .child(led)
                            .child(
                                text(move || item.get().label())
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(ink::text())
                                    .truncate()
                                    .flex_1()
                                    .min_w(px(0.0)),
                            )
                            .child(micro_badge("tty"));
                    } else {
                        blade = blade
                            .w_full()
                            .h(px(44.0))
                            .flex_shrink_0()
                            .px(px(9.0))
                            .py(px(6.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .child(led)
                            .child(
                                column()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .gap(px(2.0))
                                    .child(
                                        row()
                                            .gap(px(4.5))
                                            .items_center()
                                            .child(
                                                text(move || item.get().label())
                                                    .text_size(px(12.0))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(ink::text())
                                                    .truncate()
                                                    .flex_1()
                                                    .min_w(px(0.0)),
                                            )
                                            .child(micro_badge("tty")),
                                    )
                                    .child(
                                        text(move || slot_status_from_instance(&item.get()).label)
                                            .font_family(MONO)
                                            .text_size(px(9.5))
                                            .text_color(ink::faint()),
                                    ),
                            );
                    }
                    if let Some(rf) = &roving {
                        let member = rf.register(
                            roving_key,
                            element_ref(),
                            RovingItemOptions::new()
                                .current(move || unbound_instance_selected(store, &cur_key))
                                .on_activate(move || {
                                    if unbound_instance_selected_untracked(store, &act_key) {
                                        store.toggle_rack_bay();
                                    } else {
                                        play(Click::Crisp);
                                        store.select_instance(&act_key);
                                        if !store.rack_bay_pinned.get_untracked() {
                                            store.close_rack_bay();
                                        }
                                    }
                                }),
                        );
                        blade = bind_roving_member(blade, &member);
                    }
                    blade
                },
            );

            let discovered_candidates = each(
                move || store.candidates.get(),
                |c: &Candidate| c.status.boot_id.clone(),
                move |c, _| {
                    let candidate = c.get();
                    let attach_target = candidate.clone();
                    let label = format!("alan · {}", candidate.short_id());
                    let mut chip = view()
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(ink::line())
                        .bg(ink::panel())
                        .cursor_pointer()
                        .hover(|s| s.border_color(ink::line_strong()).bg(ink::card()))
                        .active(|s| s.scale(0.99))
                        .on_press(move || {
                            play(Click::Crisp);
                            store.attach(attach_target.clone());
                        });

                    if is_horizontal {
                        chip = chip
                            .h(px(34.0))
                            .px(px(8.0))
                            .flex_shrink_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(5.0))
                            .child(micro_badge("tty"))
                            .child(small(label).font_weight(FontWeight::MEDIUM))
                            .child(
                                text("Attach")
                                    .font_family(MONO)
                                    .text_size(px(9.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(ink::klein()),
                            );
                    } else {
                        chip = chip
                            .w_full()
                            .px(px(9.0))
                            .py(px(6.0))
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                row()
                                    .gap(px(5.0))
                                    .child(small(label).font_weight(FontWeight::MEDIUM))
                                    .child(micro_badge("tty"))
                                    .child(view().flex_1())
                                    .child(
                                        text("Attach")
                                            .font_family(MONO)
                                            .text_size(px(9.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(ink::klein()),
                                    ),
                            )
                            .child(path(format!("pid {}", candidate.status.pid)));
                    }
                    chip
                },
            );

            let container = if is_horizontal {
                row().gap(px(6.0)).items_center()
            } else {
                column().gap(px(4.0)).w_full()
            };

            container.child(attached_tty).child(discovered_candidates)
        },
    )
}

fn scratchpad_mini_module(store: Store, is_horizontal: bool) -> View {
    let tracker = rack_tracker();
    let has_ephemeral_focus = move || store.focused().is_some_and(|i| i.is_scratchpad());
    let has_ephemeral_live = move || {
        store
            .instances
            .with(|list| list.iter().any(Instance::is_scratchpad))
    };

    let led = blade_led(
        move || {
            if has_ephemeral_live() {
                ink::run()
            } else {
                ink::faint()
            }
        },
        has_ephemeral_live,
        move || {
            let live = has_ephemeral_live();
            (false, false, live, false)
        },
    );

    let mut module = view()
        .rounded(px(6.0))
        .border_1()
        .border_color(move || {
            if has_ephemeral_focus() {
                ink::line_strong()
            } else {
                ink::line()
            }
        })
        .bg(move || {
            if has_ephemeral_focus() {
                ink::card()
            } else {
                ink::well()
            }
        })
        .shadow(field_blade_shadow(false))
        .cursor_pointer()
        .hover(|s| s.border_color(ink::line_strong()).bg(ink::card()))
        .active(|s| s.scale(0.99));
    module = if let Some(parts) = use_part::<ButtonParts>(ids::RACK_SCRATCHPAD) {
        parts.bind_trigger(module)
    } else {
        module.on_press(move || {
            play(Click::Crisp);
            store.open_scratchpad();
        })
    };
    module = module.on_layout(move |b: &Bounds<Points>| {
        let frame = BladeFrame {
            origin: if is_horizontal {
                b.origin.x.0
            } else {
                b.origin.y.0
            },
            extent: if is_horizontal {
                b.size.width.0
            } else {
                b.size.height.0
            },
            scrolled: false,
        };
        if is_horizontal {
            tracker.top_blades.with(|m| {
                m.insert(SCRATCHPAD_TRACK_KEY.to_string(), frame);
            });
        } else {
            tracker.side_blades.with(|m| {
                m.insert(SCRATCHPAD_TRACK_KEY.to_string(), frame);
            });
        }
    });

    if is_horizontal {
        module = module
            .h(px(32.0))
            .px(px(9.0))
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(5.0))
            .child(led)
            .child(
                small("Quick Chat")
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ink::text()),
            );
    } else {
        module = module
            .w_full()
            .overflow_hidden()
            .px(px(8.0))
            .py(px(6.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(5.0))
            .child(led)
            .child(
                text("Quick Chat")
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ink::text())
                    .truncate()
                    .flex_1()
                    .min_w(px(0.0)),
            )
            .child(
                text("ephemeral")
                    .font_family(MONO)
                    .text_size(px(9.0))
                    .text_color(ink::faint())
                    .flex_shrink_0(),
            );
    }

    module
}

fn bind_folder_trigger(store: Store, full_width: bool) -> View {
    let tone = if full_width {
        Tone::Primary
    } else {
        Tone::Plain
    };
    let btn = if let Some(parts) = use_part::<ButtonParts>(ids::RACK_OPEN_PROJECT) {
        parts.bind_trigger(button_sized_view("+ Open Project", tone, BtnSize::Sm))
    } else {
        button_sized("+ Open Project", tone, BtnSize::Sm, move || {
            store.pick_project()
        })
    };
    if full_width {
        btn.w_full()
    } else {
        btn.flex_shrink_0()
    }
}

/// Form 3: Horizontal 1U Eurorack Project Rack strip across the top of the workbench.
pub fn render_top_rack(store: Store) -> View {
    let tracker = rack_tracker();
    effect(move || {
        let key = active_rack_key(store);
        recompute_top_notch(tracker, key.as_deref());
    });

    let roving = RovingFocus::new(
        RovingFocusOptions::new()
            .orientation(RovingOrientation::Horizontal)
            .looping(true)
            .activation(RovingActivation::Manual),
    );
    let roving_blades = roving.clone();
    let roving_tty = roving.clone();

    let blades_row = row()
        .gap(px(6.0))
        .items_center()
        .child(when(
            move || {
                store.projects.with(Vec::is_empty)
                    && unbound_tty_instances(store).is_empty()
                    && store.candidates.with(Vec::is_empty)
            },
            || {
                view()
                    .px(px(6.0))
                    .child(caption("Bind or open a project folder."))
            },
        ))
        .child(each(
            move || store.projects.get(),
            |p: &ProjectRecordDto| p.project_key.clone(),
            move |item, index| project_blade(store, item, index, true, Some(roving_blades.clone())),
        ))
        .child(unbound_tty_blades(store, true, Some(roving_tty)));

    let blades_scroll = scroll()
        .horizontal()
        .flex_1()
        .min_w(px(0.0))
        .h(px(36.0))
        .scrollbar(ScrollbarSetting::Hidden)
        .on_layout(move |b: &Bounds<Points>| {
            let x = b.origin.x.0;
            let prev = tracker.top_scroll_origin_x.with(|v| {
                let p = *v;
                *v = x;
                p
            });
            if (prev - x).abs() > 0.5 {
                let active = active_rack_key_untracked(store);
                recompute_top_notch(tracker, active.as_deref());
            }
        })
        .on_scroll(move |ev: &nsh_core::element::ScrollEvent| {
            let ox = ev.offset.x.0;
            tracker.top_scroll_offset_x.with(|v| *v = ox);
            let active = active_rack_key_untracked(store);
            recompute_top_notch(tracker, active.as_deref());
        })
        .child(blades_row);

    let trailing_controls = row()
        .gap(px(6.0))
        .items_center()
        .flex_shrink_0()
        .child(view().w(px(1.0)).h(px(20.0)).bg(ink::line()))
        .child(scratchpad_mini_module(store, true))
        .child(bind_folder_trigger(store, false));

    let mut rack = view()
        .relative()
        .overflow_hidden()
        .w_full()
        .h(px(TOP_RACK_H))
        .px(px(10.0))
        .bg(ink::sidebar())
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .on_layout(move |b: &Bounds<Points>| {
            let w = b.size.width.0;
            if w > 0.0 {
                tracker.top_rack_width.with(|v| *v = w);
                let active = active_rack_key_untracked(store);
                recompute_top_notch(tracker, active.as_deref());
            }
        });

    if is_field() {
        rack = rack.child(desk::panel_layer()).child(rack_screw_pair(true));
    }

    rack = rack.child(blades_scroll).child(trailing_controls);

    if is_field() {
        rack = rack.child(rack_screw_pair(true));
    }

    rack
}

/// Form 4: Fixed vertical 1U Project Rack in the Left Rail (`220px` wide; slots never indent or jump).
pub fn render_side_rack(store: Store) -> View {
    let tracker = rack_tracker();
    effect(move || {
        let key = active_rack_key(store);
        recompute_side_notch(tracker, key.as_deref());
    });

    let header = column()
        .gap(px(8.0))
        .child(
            row()
                .px(px(6.0))
                .pt(px(2.0))
                .items_center()
                .gap(px(6.0))
                .child(section("Projects"))
                .child(view().flex_1())
                .child(rack_screw_pair(false)),
        )
        .child(bind_folder_trigger(store, true));

    let roving = RovingFocus::new(
        RovingFocusOptions::new()
            .orientation(RovingOrientation::Vertical)
            .looping(true)
            .activation(RovingActivation::Manual),
    );
    let roving_blades = roving.clone();
    let roving_tty = roving.clone();

    let blades_col = column()
        .gap(px(4.0))
        .pb(px(6.0))
        .child(when(
            move || {
                store.projects.with(Vec::is_empty)
                    && unbound_tty_instances(store).is_empty()
                    && store.candidates.with(Vec::is_empty)
            },
            || {
                view()
                    .px(px(6.0))
                    .py(px(6.0))
                    .child(caption("Bind or open a project folder."))
            },
        ))
        .child(each(
            move || store.projects.get(),
            |p: &ProjectRecordDto| p.project_key.clone(),
            move |item, index| {
                project_blade(store, item, index, false, Some(roving_blades.clone()))
            },
        ))
        .child(unbound_tty_blades(store, false, Some(roving_tty)));

    let blades_scroll = scroll()
        .flex_1()
        .min_h(px(0.0))
        .on_layout(move |b: &Bounds<Points>| {
            let y = b.origin.y.0;
            let prev = tracker.side_scroll_origin_y.with(|v| {
                let p = *v;
                *v = y;
                p
            });
            if (prev - y).abs() > 0.5 {
                let active = active_rack_key_untracked(store);
                recompute_side_notch(tracker, active.as_deref());
            }
        })
        .on_scroll(move |ev: &nsh_core::element::ScrollEvent| {
            let oy = ev.offset.y.0;
            tracker.side_scroll_offset_y.with(|v| *v = oy);
            let active = active_rack_key_untracked(store);
            recompute_side_notch(tracker, active.as_deref());
        })
        .child(blades_col);

    let footer = column()
        .gap(px(6.0))
        .child(divider_h_inset())
        .child(scratchpad_mini_module(store, false))
        .child(when(is_field, move || {
            row()
                .px(px(4.0))
                .child(hardware::rack_screw(6.0))
                .child(view().flex_1())
                .child(hardware::rack_screw(6.0))
        }));

    let mut rail = column()
        .relative()
        .overflow_hidden()
        .w(px(SIDE_RACK_W))
        .h_full()
        .flex_shrink(0.0)
        .gap(px(8.0))
        .px(px(8.0))
        .pt(px(10.0))
        .pb(px(8.0))
        .bg(ink::sidebar())
        .on_layout(move |b: &Bounds<Points>| {
            let h = b.size.height.0;
            if h > 0.0 {
                tracker.side_rack_height.with(|v| *v = h);
                let active = active_rack_key_untracked(store);
                recompute_side_notch(tracker, active.as_deref());
            }
        });

    if is_field() {
        rail = rail.child(desk::panel_layer());
    }

    rail.child(header).child(blades_scroll).child(footer)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CartridgeKind {
    Root {
        live_key: Option<String>,
        agent_path: String,
        project_key: Option<String>,
    },
    Workstream {
        project_key: String,
        persistence: String,
        has_cron: bool,
    },
    Process {
        live_key: String,
        agent_path: String,
        pid: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BayCartridgeItem {
    key: String,
    title: String,
    avatar_seed: String,
    avatar_role: AvatarRole,
    avatar_state: &'static str,
    status_label: &'static str,
    led: LedKind,
    is_focused: bool,
    isolation_tag: Option<String>,
    git_worktree_fallback: bool,
    kind: CartridgeKind,
}

fn bay_agent_id(live_key: &str, agent_path: &str) -> String {
    format!("{live_key}::{agent_path}")
}

fn resolve_bay_agent_choice(
    cartridges: &[BayCartridgeItem],
    raw: &str,
) -> Option<(String, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    cartridges.iter().find_map(|c| match &c.kind {
        CartridgeKind::Root {
            live_key: Some(live_key),
            agent_path,
            ..
        }
        | CartridgeKind::Process {
            live_key,
            agent_path,
            ..
        } => {
            if bay_agent_id(live_key, agent_path) == trimmed || agent_path == trimmed {
                Some((live_key.clone(), agent_path.clone()))
            } else {
                None
            }
        }
        CartridgeKind::Root { live_key: None, .. } | CartridgeKind::Workstream { .. } => None,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BaySummary {
    header_title: String,
    led: LedKind,
    ws_count: usize,
    proc_count: usize,
    has_project: bool,
}

fn bay_summary(store: Store) -> BaySummary {
    if let Some(p) = store.focused_project() {
        let slot_idx = store
            .projects
            .with(|ps| ps.iter().position(|x| x.project_key == p.project_key));
        let st = project_slot_status(store, &p);
        let ws_count = p.streams.iter().filter(|s| s.state != "archived").count();
        let proc_count = store
            .instance_for_project(&p)
            .map(|i| {
                i.snap
                    .processes
                    .iter()
                    .filter(|pr| pr.agent_path != i.snap.root_agent)
                    .count()
            })
            .unwrap_or(0);
        return BaySummary {
            header_title: format_bay_title(&p.display_name(), slot_idx),
            led: st.led,
            ws_count,
            proc_count,
            has_project: true,
        };
    }

    if let Some(inst) = store.focused() {
        let st = slot_status_from_instance(&inst);
        let proc_count = inst
            .snap
            .processes
            .iter()
            .filter(|pr| pr.agent_path != inst.snap.root_agent)
            .count();
        let name = if inst.is_scratchpad() {
            "Scratchpad".to_string()
        } else {
            inst.label()
        };
        return BaySummary {
            header_title: format_bay_title(&name, None),
            led: st.led,
            ws_count: 0,
            proc_count,
            has_project: false,
        };
    }

    BaySummary {
        header_title: "PROJECT · BAY".to_string(),
        led: LedKind::Idle,
        ws_count: 0,
        proc_count: 0,
        has_project: false,
    }
}

fn build_bay_cartridges_for_project(
    p: &ProjectRecordDto,
    inst_opt: Option<&Instance>,
    focused_key: Option<&str>,
    focused_agent: Option<&str>,
    is_starting: bool,
) -> Vec<BayCartridgeItem> {
    let mut out = Vec::new();
    let live_key = inst_opt.map(|i| i.key().to_string());
    let root_agent = inst_opt
        .map(|i| {
            if i.snap.root_agent.is_empty() {
                "/agent/root".to_string()
            } else {
                i.snap.root_agent.clone()
            }
        })
        .unwrap_or_else(|| "/agent/root".to_string());

    let root_status = if is_starting {
        SlotStatus {
            label: "starting…",
            avatar_state: "attaching",
            led: LedKind::Starting,
            is_yield: false,
            is_starting: true,
            is_running: false,
            is_error: false,
            is_tty: false,
            pid_badge: None,
        }
    } else if let Some(inst) = inst_opt {
        slot_status_from_instance(inst)
    } else if p.counts.paused_error > 0 {
        SlotStatus {
            label: "error",
            avatar_state: "paused_error",
            led: LedKind::Error,
            is_yield: false,
            is_starting: false,
            is_running: false,
            is_error: true,
            is_tty: false,
            pid_badge: None,
        }
    } else {
        SlotStatus {
            label: "idle",
            avatar_state: "idle",
            led: LedKind::Idle,
            is_yield: false,
            is_starting: false,
            is_running: false,
            is_error: false,
            is_tty: false,
            pid_badge: None,
        }
    };

    let root_focused = match (&live_key, focused_key, focused_agent) {
        (Some(k), Some(fk), Some(fa)) => k == fk && fa == root_agent,
        (None, _, _) => true,
        _ => false,
    };

    out.push(BayCartridgeItem {
        key: format!("root:{}", p.project_key),
        title: "Root".to_string(),
        avatar_seed: format!("root:{}", p.project_key),
        avatar_role: AvatarRole::Root,
        avatar_state: root_status.avatar_state,
        status_label: root_status.label,
        led: root_status.led,
        is_focused: root_focused,
        isolation_tag: None,
        git_worktree_fallback: false,
        kind: CartridgeKind::Root {
            live_key: live_key.clone(),
            agent_path: root_agent.clone(),
            project_key: Some(p.project_key.clone()),
        },
    });

    let branches = inst_opt.map(|i| i.snap.branches.as_slice()).unwrap_or(&[]);
    for ws in p.streams.iter().filter(|s| s.state != "archived") {
        let (iso_tag, git_fallback) = workstream_isolation_badge(ws, branches);
        let persistence = match ws.persistence.as_str() {
            "one_off" | "one-off" => "one-off",
            _ => "persistent",
        }
        .to_string();
        out.push(BayCartridgeItem {
            key: format!("ws:{}:{}", p.project_key, ws.name),
            title: ws.name.clone(),
            avatar_seed: ws.name.clone(),
            avatar_role: AvatarRole::Worker,
            avatar_state: normalize_avatar_state(&ws.state),
            status_label: normalize_proc_label(&ws.state),
            led: led_kind_from_proc(&ws.state),
            is_focused: false,
            isolation_tag: Some(iso_tag),
            git_worktree_fallback: git_fallback,
            kind: CartridgeKind::Workstream {
                project_key: p.project_key.clone(),
                persistence,
                has_cron: ws.cron_binding.is_some(),
            },
        });
    }

    if let (Some(inst), Some(k)) = (inst_opt, live_key) {
        for pr in inst
            .snap
            .processes
            .iter()
            .filter(|pr| pr.agent_path != root_agent)
        {
            let (iso_tag, git_fallback) = process_isolation_badge(&pr.isolation);
            let proc_focused = focused_key == Some(k.as_str())
                && focused_agent.is_some_and(|fa| fa == pr.agent_path);
            let title = if !pr.title.trim().is_empty() {
                format!("{} · #{}", pr.title.trim(), pr.pid)
            } else if pr.agent_path.trim().is_empty() {
                format!("Process #{}", pr.pid)
            } else {
                let tail = pr.agent_path.rsplit('/').next().unwrap_or(&pr.agent_path);
                format!("Proc {tail} · #{}", pr.pid)
            };
            out.push(BayCartridgeItem {
                key: format!("proc:{k}:{}", pr.agent_path),
                title,
                avatar_seed: pr.agent_path.clone(),
                avatar_role: AvatarRole::Worker,
                avatar_state: normalize_avatar_state(&pr.status),
                status_label: normalize_proc_label(&pr.status),
                led: led_kind_from_proc(&pr.status),
                is_focused: proc_focused,
                isolation_tag: Some(iso_tag),
                git_worktree_fallback: git_fallback,
                kind: CartridgeKind::Process {
                    live_key: k.clone(),
                    agent_path: pr.agent_path.clone(),
                    pid: pr.pid,
                },
            });
        }
    }

    out
}

fn bay_cartridges(store: Store) -> Vec<BayCartridgeItem> {
    let focused_inst = store.focused();
    let focused_key = focused_inst.as_ref().map(|i| i.key().to_string());
    let focused_agent = focused_inst.as_ref().map(Instance::agent_path);

    if let Some(p) = store.focused_project() {
        let inst_opt = store.instance_for_project(&p);
        let starting = store.is_starting_project(&p.canonical_root_path);
        return build_bay_cartridges_for_project(
            &p,
            inst_opt.as_ref(),
            focused_key.as_deref(),
            focused_agent.as_deref(),
            starting,
        );
    }

    if let Some(inst) = focused_inst {
        let mut out = Vec::new();
        let k = inst.key().to_string();
        let root_agent = if inst.snap.root_agent.is_empty() {
            "/agent/root".to_string()
        } else {
            inst.snap.root_agent.clone()
        };
        let st = slot_status_from_instance(&inst);
        let root_focused = inst.agent_path() == root_agent;
        out.push(BayCartridgeItem {
            key: format!("root:{k}"),
            title: "Root".to_string(),
            avatar_seed: format!("root:{k}"),
            avatar_role: AvatarRole::Root,
            avatar_state: st.avatar_state,
            status_label: st.label,
            led: st.led,
            is_focused: root_focused,
            isolation_tag: None,
            git_worktree_fallback: false,
            kind: CartridgeKind::Root {
                live_key: Some(k.clone()),
                agent_path: root_agent.clone(),
                project_key: None,
            },
        });
        for pr in inst
            .snap
            .processes
            .iter()
            .filter(|pr| pr.agent_path != root_agent)
        {
            let (iso_tag, git_fallback) = process_isolation_badge(&pr.isolation);
            let proc_focused = inst.agent_path() == pr.agent_path;
            let title = if !pr.title.trim().is_empty() {
                format!("{} · #{}", pr.title.trim(), pr.pid)
            } else {
                let tail = pr.agent_path.rsplit('/').next().unwrap_or(&pr.agent_path);
                format!("Proc {tail} · #{}", pr.pid)
            };
            out.push(BayCartridgeItem {
                key: format!("proc:{k}:{}", pr.agent_path),
                title,
                avatar_seed: pr.agent_path.clone(),
                avatar_role: AvatarRole::Worker,
                avatar_state: normalize_avatar_state(&pr.status),
                status_label: normalize_proc_label(&pr.status),
                led: led_kind_from_proc(&pr.status),
                is_focused: proc_focused,
                isolation_tag: Some(iso_tag),
                git_worktree_fallback: git_fallback,
                kind: CartridgeKind::Process {
                    live_key: k.clone(),
                    agent_path: pr.agent_path.clone(),
                    pid: pr.pid,
                },
            });
        }
        return out;
    }

    Vec::new()
}

fn bay_header(store: Store, bay: BayPalette, compact_subline: bool) -> View {
    let summary = move || bay_summary(store);
    let led = view().flex_shrink_0().child(each(
        move || vec![summary().led],
        |k: &LedKind| *k as u8,
        move |k_sig, _| {
            let k = k_sig.get();
            hardware::rack_led(led_color_for_kind(k, true), k != LedKind::Idle, 8.5)
        },
    ));

    let pin_btn_view = view()
        .h(px(21.0))
        .px(px(7.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(move || {
            if store.rack_bay_pinned.get() {
                bay.focus_rim
            } else {
                bay.line
            }
        })
        .bg(move || {
            if store.rack_bay_pinned.get() {
                bay.card_active
            } else {
                bay.well_bg
            }
        })
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .hover(|s| s.border_color(bay.line_strong).bg(bay.card_hover))
        .active(|s| s.scale(0.97))
        .child(
            apply_font(
                text(move || {
                    if store.rack_bay_pinned.get() {
                        "Pinned"
                    } else {
                        "Pin"
                    }
                }),
                chrome_font(),
            )
            .text_size(px(10.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(move || {
                if store.rack_bay_pinned.get() {
                    bay.focus_rim
                } else {
                    bay.fg_muted
                }
            }),
        );
    let pin_btn = if let Some(pin_parts) = use_part::<SwitchParts>(ids::RACK_BAY_PINNED) {
        pin_parts.bind(pin_btn_view)
    } else {
        pin_btn_view.on_press(move || store.toggle_rack_bay_pin())
    };

    let close_btn = view()
        .w(px(21.0))
        .h(px(21.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(bay.line)
        .bg(bay.well_bg)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .hover(|s| s.border_color(bay.line_strong).bg(bay.card_hover))
        .active(|s| s.scale(0.96))
        .on_press(move || {
            play(Click::Soft);
            store.close_rack_bay();
        })
        .child(
            text("×")
                .font_family(MONO)
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(bay.fg_muted),
        );

    let counts_text = move || {
        let s = summary();
        format!("{} WS · {} PROC", s.ws_count, s.proc_count)
    };

    let title_text = apply_font(text(move || summary().header_title), chrome_font())
        .tabular_nums()
        .text_size(px(10.5))
        .font_weight(FontWeight::SEMIBOLD)
        .letter_spacing(px(0.6))
        .text_color(bay.fg)
        .truncate()
        .flex_1()
        .min_w(px(0.0));

    let counts_label = text(counts_text)
        .font_family(MONO)
        .tabular_nums()
        .text_size(px(9.5))
        .text_color(bay.fg_faint)
        .flex_shrink_0();

    if compact_subline {
        column()
            .w_full()
            .gap(px(2.0))
            .child(
                row()
                    .w_full()
                    .gap(px(6.0))
                    .items_center()
                    .child(led)
                    .child(title_text)
                    .child(pin_btn)
                    .child(close_btn),
            )
            .child(view().pl(px(14.5)).child(counts_label))
    } else {
        row()
            .w_full()
            .gap(px(8.0))
            .items_center()
            .child(led)
            .child(title_text)
            .child(counts_label)
            .child(pin_btn)
            .child(close_btn)
    }
}

fn activate_bay_cartridge(store: Store, item: BayCartridgeItem) {
    play(Click::Crisp);
    match item.kind {
        CartridgeKind::Root {
            live_key: Some(k),
            agent_path,
            ..
        } => {
            store.focus_agent_from_bay(&k, agent_path);
        }
        CartridgeKind::Root {
            live_key: None,
            project_key: Some(pk),
            ..
        } => {
            store.select_project(&pk);
            if !store.rack_bay_pinned.get_untracked() {
                store.close_rack_bay();
            }
        }
        CartridgeKind::Workstream { project_key, .. } => {
            store.select_project(&project_key);
            if !store.rack_bay_pinned.get_untracked() {
                store.close_rack_bay();
            }
        }
        CartridgeKind::Process {
            live_key,
            agent_path,
            ..
        } => {
            store.focus_agent_from_bay(&live_key, agent_path);
        }
        CartridgeKind::Root {
            live_key: None,
            project_key: None,
            ..
        } => {}
    }
}

fn bay_cartridge(
    store: Store,
    bay: BayPalette,
    item: ReadSignal<BayCartridgeItem>,
    card_width: Option<f32>,
    roving: Option<RovingFocus>,
) -> View {
    let initial = item.get();
    let is_root = matches!(initial.kind, CartridgeKind::Root { .. });
    let roving_key = format!("cartridge:{}", initial.key);
    let av_seed = initial.avatar_seed.clone();
    let av_role = initial.avatar_role;

    let avatar_view = avatar::agent_avatar(
        av_seed,
        av_role,
        move || item.get().avatar_state.to_string(),
        22.0,
    );

    let avatar_slot = if is_root {
        view()
            .w(px(28.0))
            .h(px(28.0))
            .rounded(px(14.0))
            .border_1()
            .border_color(move || {
                if item.get().is_focused {
                    bay.focus_rim
                } else {
                    bay.root_ring
                }
            })
            .bg(bay.well_bg)
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .child(avatar_view)
    } else {
        view()
            .w(px(26.0))
            .h(px(26.0))
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .child(avatar_view)
    };

    let led = view().flex_shrink_0().child(each(
        move || vec![item.get().led],
        |k: &LedKind| *k as u8,
        move |k_sig, _| {
            let k = k_sig.get();
            hardware::rack_led(led_color_for_kind(k, true), k != LedKind::Idle, 8.0)
        },
    ));

    let line1 = row()
        .gap(px(5.0))
        .items_start()
        .child(
            text(move || item.get().title)
                .text_size(px(12.0))
                .line_height(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(bay.fg)
                .number_of_lines(2u32)
                .text_overflow(EllipsizeMode::Tail)
                .flex_1()
                .min_w(px(0.0)),
        )
        .child(when(
            move || matches!(item.get().kind, CartridgeKind::Root { .. }),
            move || bay_micro_tag(bay, "CTRL", true),
        ))
        .child(view().pt(px(2.5)).child(led));

    let line2 = row()
        .gap(px(5.0))
        .items_center()
        .child(
            text(move || item.get().status_label)
                .font_family(MONO)
                .text_size(px(10.0))
                .text_color(move || {
                    let st = item.get();
                    match st.led {
                        LedKind::Idle => bay.fg_muted,
                        other => led_color_for_kind(other, true),
                    }
                }),
        )
        .child(when(
            move || matches!(item.get().kind, CartridgeKind::Root { .. }),
            move || {
                text(move || match item.get().kind {
                    CartridgeKind::Root {
                        live_key: Some(_), ..
                    } => "/agent/root",
                    _ => "lazy-boot",
                })
                .font_family(MONO)
                .text_size(px(9.5))
                .text_color(bay.fg_faint)
            },
        ))
        .child(when(
            move || matches!(item.get().kind, CartridgeKind::Workstream { .. }),
            move || {
                text(move || match item.get().kind {
                    CartridgeKind::Workstream { persistence, .. } => persistence,
                    _ => String::new(),
                })
                .font_family(MONO)
                .text_size(px(9.5))
                .text_color(bay.fg_faint)
            },
        ))
        .child(when(
            move || {
                matches!(
                    item.get().kind,
                    CartridgeKind::Workstream { has_cron: true, .. }
                )
            },
            move || bay_micro_tag(bay, "cron", false),
        ))
        .child(when(
            move || matches!(item.get().kind, CartridgeKind::Process { .. }),
            move || {
                text(move || match item.get().kind {
                    CartridgeKind::Process { pid, .. } => format!("#{pid}"),
                    _ => String::new(),
                })
                .font_family(MONO)
                .tabular_nums()
                .text_size(px(9.5))
                .text_color(bay.fg_faint)
            },
        ))
        .child(view().flex_1())
        .child(when(
            move || item.get().isolation_tag.is_some(),
            move || {
                bay_micro_tag(
                    bay,
                    move || item.get().isolation_tag.unwrap_or_default(),
                    false,
                )
            },
        ))
        .child(when(
            move || item.get().git_worktree_fallback,
            move || bay_micro_tag(bay, "git-worktree", false),
        ));

    let mut card_view = view()
        .min_h(px(54.0))
        .px(px(10.0))
        .py(px(8.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(move || {
            if item.get().is_focused {
                bay.focus_rim
            } else {
                bay.line
            }
        })
        .bg(move || {
            if item.get().is_focused {
                bay.card_active
            } else {
                bay.card_bg
            }
        })
        .shadow(bay_card_shadow(false))
        .cursor_pointer()
        .transition_colors()
        .duration(100.0)
        .ease_in_out()
        .hover(move |s| s.border_color(bay.line_strong).bg(bay.card_hover))
        .active(|s| s.scale(0.99))
        .on_press(move || activate_bay_cartridge(store, item.get()))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(avatar_slot)
        .child(
            column()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(4.0))
                .child(line1)
                .child(line2),
        );

    if let Some(rf) = roving {
        let member = rf.register(
            roving_key,
            element_ref(),
            RovingItemOptions::new()
                .current(move || item.get().is_focused)
                .on_activate(move || activate_bay_cartridge(store, item.get())),
        );
        card_view = bind_roving_member(card_view, &member);
    }

    if let Some(w) = card_width {
        card_view = card_view.w(px(w)).flex_shrink_0();
    } else {
        card_view = card_view.w_full();
    }

    card_view
}

fn new_workstream_cartridge(
    store: Store,
    bay: BayPalette,
    card_width: Option<f32>,
    roving: Option<RovingFocus>,
) -> View {
    let mut trigger = view()
        .min_h(px(54.0))
        .px(px(10.0))
        .py(px(8.0))
        .rounded(px(6.0))
        .border_1()
        .border_dashed()
        .border_color(move || {
            if store.workstream_form_open.get() {
                bay.focus_rim
            } else {
                bay.line_strong
            }
        })
        .bg(move || {
            if store.workstream_form_open.get() {
                bay.card_active
            } else {
                ink::clear()
            }
        })
        .cursor_pointer()
        .hover(move |s| s.border_color(bay.fg_muted).bg(bay.card_hover))
        .active(|s| s.scale(0.99));
    trigger = if let Some(parts) = use_part::<DisclosureParts>(ids::RACK_WORKSTREAM_FORM_OPEN) {
        parts.bind_trigger(trigger, "New Workstream")
    } else {
        trigger.on_press(move || {
            play(Click::Toggle);
            store.workstream_form_open.update(|open| *open = !*open);
        })
    };
    if let Some(rf) = roving {
        let member = rf.register(
            "cartridge:__new_workstream__",
            element_ref(),
            RovingItemOptions::new()
                .current(move || store.workstream_form_open.get())
                .on_activate(move || {
                    play(Click::Toggle);
                    store.workstream_form_open.update(|open| *open = !*open);
                }),
        );
        trigger = bind_roving_member(trigger, &member);
    }
    trigger = trigger
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(
            view()
                .w(px(24.0))
                .h(px(24.0))
                .rounded(px(5.0))
                .border_1()
                .border_color(bay.line_strong)
                .bg(bay.well_bg)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    text("+")
                        .font_family(MONO)
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(bay.fg),
                ),
        )
        .child(
            column()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(
                    text("+ New")
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(bay.fg),
                )
                .child(
                    text("Add workstream")
                        .font_family(MONO)
                        .text_size(px(9.5))
                        .text_color(bay.fg_faint),
                ),
        );

    if let Some(w) = card_width {
        trigger = trigger.w(px(w)).flex_shrink_0();
    } else {
        trigger = trigger.w_full();
    }

    trigger
}

fn bay_segment_bar(bay: BayPalette) -> View {
    view()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .p(px(2.0))
        .h(px(25.0))
        .rounded(px(5.0))
        .border_1()
        .border_color(bay.line)
        .bg(bay.well_bg)
}

fn bay_segment_view(
    bay: BayPalette,
    label: &'static str,
    active: impl Fn() -> bool + 'static,
    compact: bool,
) -> View {
    let active_bg = std::rc::Rc::new(active);
    let active_text = active_bg.clone();
    view()
        .h(px(19.0))
        .px(px(if compact { 6.5 } else { 8.0 }))
        .rounded(px(3.5))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .bg(move || {
            if active_bg() {
                bay.card_hover
            } else {
                ink::clear()
            }
        })
        .hover(move |s| s.bg(bay.card_bg))
        .child(
            apply_font(text(label), chrome_font())
                .text_size(px(if compact { 9.5 } else { 10.5 }))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || if active_text() { bay.fg } else { bay.fg_muted }),
        )
}

fn bay_segment(
    bay: BayPalette,
    label: &'static str,
    active: impl Fn() -> bool + 'static,
    action: impl Fn() + 'static,
    compact: bool,
) -> View {
    bay_segment_view(bay, label, active, compact).on_press(move || {
        play(Click::Toggle);
        action();
    })
}

fn bay_input_box(
    bay: BayPalette,
    placeholder: &'static str,
    value: Signal<String>,
    parts: Option<InputParts>,
    on_submit: impl Fn() + 'static,
    on_escape: impl Fn() + 'static,
) -> View {
    let mut inp = input()
        .w_full()
        .text_size(px(11.5))
        .text_color(bay.fg)
        .placeholder(placeholder)
        .placeholder_color(bay.fg_faint)
        .caret_color(bay.focus_rim)
        .value(move || value.get())
        .on_key_press(move |key: &str| {
            if key == "Escape" {
                on_escape();
            }
        })
        .on_submit(move |_: &str| on_submit());
    inp = if let Some(p) = parts {
        p.bind_text_input(inp)
    } else {
        inp.on_change(move |v: &str| value.set(v.to_string()))
    };
    view()
        .h(px(26.0))
        .px(px(8.0))
        .rounded(px(5.0))
        .border_1()
        .border_color(bay.line)
        .bg(bay.well_bg)
        .flex()
        .items_center()
        .child(inp)
}

fn workstream_creation_form(store: Store, bay: BayPalette, single_row: bool) -> View {
    let ws_form_parts = use_part::<DisclosureParts>(ids::RACK_WORKSTREAM_FORM_OPEN);
    let ws_name_parts = use_part::<InputParts>(ids::RACK_WORKSTREAM_NAME);
    let ws_scope_parts = use_part::<InputParts>(ids::RACK_WORKSTREAM_SCOPE);
    let ws_iso_parts = use_part::<SelectParts>(ids::RACK_WORKSTREAM_ISOLATION);
    let ws_create_parts = use_part::<ButtonParts>(ids::RACK_WORKSTREAM_CREATE);

    let submit_ws = move || {
        let _ = submit_workstream_from_store(store);
    };

    let close_form = move || store.workstream_form_open.set(false);

    let persist_bar = bay_segment_bar(bay)
        .child(bay_segment(
            bay,
            "Persistent",
            move || store.workstream_persistence.get() == "persistent",
            move || store.workstream_persistence.set("persistent"),
            !single_row,
        ))
        .child(bay_segment(
            bay,
            "One-off",
            move || store.workstream_persistence.get() == "one-off",
            move || store.workstream_persistence.set("one-off"),
            !single_row,
        ));

    let mut isolation_bar = bay_segment_bar(bay)
        .child(if let Some(iso) = &ws_iso_parts {
            iso.bind_option(
                bay_segment_view(
                    bay,
                    "Read-Only",
                    move || store.workstream_write_mode.get() == "read-only",
                    !single_row,
                ),
                "read-only",
                "Read-Only",
            )
        } else {
            bay_segment(
                bay,
                "Read-Only",
                move || store.workstream_write_mode.get() == "read-only",
                move || store.workstream_write_mode.set("read-only"),
                !single_row,
            )
        })
        .child(if let Some(iso) = &ws_iso_parts {
            iso.bind_option(
                bay_segment_view(
                    bay,
                    "Shared",
                    move || store.workstream_write_mode.get() == "shared-queue",
                    !single_row,
                ),
                "shared-queue",
                "Shared",
            )
        } else {
            bay_segment(
                bay,
                "Shared",
                move || store.workstream_write_mode.get() == "shared-queue",
                move || store.workstream_write_mode.set("shared-queue"),
                !single_row,
            )
        })
        .child(if let Some(iso) = &ws_iso_parts {
            iso.bind_option(
                bay_segment_view(
                    bay,
                    "Isolated (CoW)",
                    move || store.workstream_write_mode.get() == "worktree",
                    !single_row,
                ),
                "worktree",
                "Isolated (CoW)",
            )
        } else {
            bay_segment(
                bay,
                "Isolated (CoW)",
                move || store.workstream_write_mode.get() == "worktree",
                move || store.workstream_write_mode.set("worktree"),
                !single_row,
            )
        });
    if let Some(iso) = &ws_iso_parts {
        isolation_bar = iso.bind_group(isolation_bar);
    }

    let create_btn_view = view()
        .h(px(25.0))
        .px(px(10.0))
        .rounded(px(4.5))
        .bg(bay.primary_bg)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.opacity(0.92))
        .active(|s| s.scale(0.97))
        .child(
            apply_font(text("Create"), chrome_font())
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(bay.primary_fg),
        );
    let create_btn = if let Some(btn) = &ws_create_parts {
        btn.bind_trigger(create_btn_view)
    } else {
        create_btn_view.on_press(submit_ws)
    };

    let cancel_btn = view()
        .h(px(25.0))
        .px(px(7.0))
        .rounded(px(4.5))
        .border_1()
        .border_color(bay.line)
        .bg(bay.well_bg)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.border_color(bay.line_strong).bg(bay.card_hover))
        .active(|s| s.scale(0.97))
        .on_press(move || {
            play(Click::Soft);
            close_form();
        })
        .child(
            text("×")
                .font_family(MONO)
                .text_size(px(11.5))
                .text_color(bay.fg_muted),
        );

    let name_box = bay_input_box(
        bay,
        "name (e.g. api-refactor)",
        store.workstream_name,
        ws_name_parts,
        submit_ws,
        close_form,
    );
    let scope_box = bay_input_box(
        bay,
        "scope or goal summary",
        store.workstream_scope,
        ws_scope_parts,
        submit_ws,
        close_form,
    );

    let form_view = if single_row {
        view()
            .w_full()
            .pt(px(8.0))
            .border_t_1()
            .border_t_color(bay.line)
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .child(name_box.w(px(155.0)))
            .child(scope_box.flex_1().min_w(px(170.0)))
            .child(persist_bar)
            .child(isolation_bar)
            .child(create_btn)
            .child(cancel_btn)
    } else {
        column()
            .w_full()
            .pt(px(8.0))
            .border_t_1()
            .border_t_color(bay.line)
            .gap(px(6.0))
            .child(name_box.w_full())
            .child(scope_box.w_full())
            .child(row().gap(px(6.0)).child(persist_bar))
            .child(isolation_bar)
            .child(
                row()
                    .gap(px(6.0))
                    .child(view().flex_1())
                    .child(cancel_btn)
                    .child(create_btn),
            )
    };
    if let Some(open) = &ws_form_parts {
        open.bind_content(form_view)
    } else {
        form_view
    }
}

/// Form 3: Full-width split-drawer recessed bay beneath `render_top_rack`.
pub fn render_top_bay(store: Store) -> View {
    let tracker = rack_tracker();
    let bay = bay_palette();
    let bay_open_parts = use_part::<DisclosureParts>(ids::RACK_BAY_OPEN);
    let roving = RovingFocus::new(
        RovingFocusOptions::new()
            .orientation(RovingOrientation::Both)
            .looping(true)
            .activation(RovingActivation::Manual),
    );

    let notch = when(
        move || active_rack_key(store).is_some(),
        move || {
            view()
                .absolute()
                .top(px(-NOTCH_UP_H + 1.0))
                .left(move || px((tracker.top_notch_x.get() - NOTCH_UP_W * 0.5).max(12.0)))
                .child(hardware::rack_notch_up(
                    NOTCH_UP_W, NOTCH_UP_H, bay.bay_bg, bay.rim,
                ))
        },
    );

    let cards_scroll_section = when(
        move || store.focused_project().is_some() || store.focused().is_some(),
        {
            let roving = roving.clone();
            move || {
                let roving_cards = roving.clone();
                let roving_new = roving.clone();
                let cards_grid = view()
                    .w_full()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(each(
                        move || bay_cartridges(store),
                        |c: &BayCartridgeItem| c.key.clone(),
                        move |item, _| {
                            bay_cartridge(
                                store,
                                bay,
                                item,
                                Some(TOP_CARTRIDGE_W),
                                Some(roving_cards.clone()),
                            )
                        },
                    ))
                    .child(when(
                        move || store.focused_project().is_some(),
                        move || {
                            new_workstream_cartridge(
                                store,
                                bay,
                                Some(TOP_CARTRIDGE_W),
                                Some(roving_new.clone()),
                            )
                        },
                    ));

                scroll()
                    .w_full()
                    .max_h(px(TOP_BAY_GRID_MAX_H))
                    .child(cards_grid)
            }
        },
    );

    let empty_hint = when(
        move || store.focused_project().is_none() && store.focused().is_none(),
        move || {
            view().py(px(8.0)).child(
                text("Select a project blade to inspect Root, Workstreams, and Processes.")
                    .text_size(px(11.5))
                    .text_color(bay.fg_muted),
            )
        },
    );

    let form_row = when(
        move || store.workstream_form_open.get() && store.focused_project().is_some(),
        move || workstream_creation_form(store, bay, true),
    );

    let mut inner_surface = view()
        .relative()
        .overflow_hidden()
        .w_full()
        .bg(bay.bay_bg)
        .shadow(bay_recessed_shadow(true));

    if is_field() {
        inner_surface = inner_surface.child(hardware::bay_perforated_backdrop());
    }

    inner_surface = inner_surface.child(
        column()
            .relative()
            .w_full()
            .px(px(16.0))
            .py(px(10.0))
            .gap(px(10.0))
            .child(bay_header(store, bay, false))
            .child(empty_hint)
            .child(cards_scroll_section)
            .child(form_row),
    );
    if let Some(open) = &bay_open_parts {
        inner_surface = open.bind_content(inner_surface);
    }

    view().relative().w_full().child(inner_surface).child(notch)
}

/// Form 4: Rightward pull-out tall vertical recessed chassis bay beside `render_side_rack`.
pub fn render_side_bay(store: Store) -> View {
    let tracker = rack_tracker();
    let bay = bay_palette();
    let bay_open_parts = use_part::<DisclosureParts>(ids::RACK_BAY_OPEN);
    let roving = RovingFocus::new(
        RovingFocusOptions::new()
            .orientation(RovingOrientation::Vertical)
            .looping(true)
            .activation(RovingActivation::Manual),
    );

    let notch = when(
        move || active_rack_key(store).is_some(),
        move || {
            view()
                .absolute()
                .left(px(-NOTCH_LEFT_W + 1.0))
                .top(move || px((tracker.side_notch_y.get() - NOTCH_LEFT_H * 0.5).max(12.0)))
                .child(hardware::rack_notch_left(
                    NOTCH_LEFT_W,
                    NOTCH_LEFT_H,
                    bay.bay_bg,
                    bay.rim,
                ))
        },
    );

    let cards_scroll_section = when(
        move || store.focused_project().is_some() || store.focused().is_some(),
        {
            let roving = roving.clone();
            move || {
                let roving_cards = roving.clone();
                let roving_new = roving.clone();
                let cards_list = column()
                    .w_full()
                    .gap(px(6.0))
                    .pb(px(4.0))
                    .child(each(
                        move || bay_cartridges(store),
                        |c: &BayCartridgeItem| c.key.clone(),
                        move |item, _| {
                            bay_cartridge(store, bay, item, None, Some(roving_cards.clone()))
                        },
                    ))
                    .child(when(
                        move || store.focused_project().is_some(),
                        move || {
                            new_workstream_cartridge(store, bay, None, Some(roving_new.clone()))
                        },
                    ));

                scroll().flex_1().min_h(px(0.0)).child(cards_list)
            }
        },
    );

    let empty_hint = when(
        move || store.focused_project().is_none() && store.focused().is_none(),
        move || {
            view().py(px(8.0)).child(
                text("Select a project blade to inspect Root, Workstreams, and Processes.")
                    .text_size(px(11.5))
                    .text_color(bay.fg_muted),
            )
        },
    );

    let form_footer = when(
        move || store.workstream_form_open.get() && store.focused_project().is_some(),
        move || workstream_creation_form(store, bay, false),
    );

    let mut inner_surface = view()
        .relative()
        .overflow_hidden()
        .w_full()
        .h_full()
        .bg(bay.bay_bg)
        .shadow(bay_recessed_shadow(false));

    if is_field() {
        inner_surface = inner_surface.child(hardware::bay_perforated_backdrop());
    }

    inner_surface = inner_surface.child(
        column()
            .relative()
            .w_full()
            .h_full()
            .p(px(12.0))
            .gap(px(10.0))
            .child(bay_header(store, bay, true))
            .child(empty_hint)
            .child(cards_scroll_section)
            .child(form_footer),
    );
    if let Some(open) = &bay_open_parts {
        inner_surface = open.bind_content(inner_surface);
    }

    view()
        .relative()
        .w(px(SIDE_BAY_W))
        .h_full()
        .flex_shrink(0.0)
        .child(inner_surface)
        .child(notch)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::cli_bridge::{CronStreamPolicyDto, ProjectCountsDto};
    use crate::client::Snapshot;
    use crate::discovery::HostStatus;
    use crate::model::{Activity, PendingRequest, ProcessNode};
    use crate::state::Link;

    fn test_instance(
        managed: bool,
        ephemeral: bool,
        activity: Activity,
        requests: usize,
    ) -> Instance {
        let mut snap = Snapshot {
            root_agent: "/agent/1".into(),
            agent: "/agent/1".into(),
            activity,
            ..Snapshot::default()
        };
        for n in 0..requests {
            snap.requests.push(PendingRequest::from_files(
                &format!("r{n}"),
                "confirmation",
                "Allow?",
                "{}",
            ));
        }
        Instance {
            candidate: Candidate {
                runtime_dir: "/tmp/alan-test".into(),
                status: HostStatus {
                    version: 2,
                    local_attachment_protocol_version: 4,
                    boot_id: "boot-1".into(),
                    pid: 1,
                    readiness: "ready".into(),
                    socket: "/tmp/alan-test/Alan OS/namespace.ap.sock".into(),
                },
            },
            agent: Some("/agent/1".into()),
            focus_epoch: 0,
            link: Link::Live,
            snap,
            live: String::new(),
            output_watermark: 0,
            managed,
            ephemeral,
            project_name: Some("alan".into()),
            project_dir: None,
            posture: String::new(),
        }
    }

    fn test_project(streams: Vec<WorkstreamDto>) -> ProjectRecordDto {
        ProjectRecordDto {
            project_key: "proj_alan".into(),
            canonical_root_path: PathBuf::from("/tmp/alan"),
            grant_ref: Some("alan".into()),
            counts: ProjectCountsDto::default(),
            active_non_archived: streams.len(),
            unread_inbox_count: 2,
            streams,
        }
    }

    #[test]
    fn slot_status_unifies_idle_and_flags_yield_and_tty() {
        let idle_managed = test_instance(true, false, Activity::Idle, 0);
        let st = slot_status_from_instance(&idle_managed);
        assert_eq!(st.label, "idle");
        assert!(!st.is_tty);
        assert!(!st.is_yield);
        assert!(!st.is_lit());

        let tty_running = test_instance(false, false, Activity::Running, 0);
        let st = slot_status_from_instance(&tty_running);
        assert_eq!(st.label, "running");
        assert!(st.is_tty);
        assert!(st.is_running);
        assert!(st.is_lit());

        let yielded = test_instance(false, false, Activity::Paused, 1);
        let st = slot_status_from_instance(&yielded);
        assert_eq!(st.label, "yield");
        assert!(st.is_yield);
        assert!(st.is_tty);
        assert!(st.is_lit());
    }

    #[test]
    fn isolation_tags_and_process_labels_avoid_worktree_and_sleeping_jargon() {
        assert_eq!(compact_isolation_tag("worktree"), "CoW");
        assert_eq!(compact_isolation_tag("native_cow"), "CoW");
        assert_eq!(compact_isolation_tag("shared_queue"), "Shared");
        assert_eq!(compact_isolation_tag("read_only"), "RO");
        assert_eq!(normalize_proc_label("sleeping"), "idle");
        assert_eq!(normalize_proc_label("working"), "running");
        assert_eq!(normalize_proc_label("needs you"), "yield");

        let ws_cow = WorkstreamDto {
            name: "cow-stream".into(),
            scope: "Parallel edits".into(),
            persistence: "persistent".into(),
            state: "idle".into(),
            write_mode: "worktree".into(),
            worktree_ref: Some("apfs-clone://ws".into()),
            cron_binding: None,
            updated_at: String::new(),
        };
        assert_eq!(
            workstream_isolation_badge(&ws_cow, &[]),
            ("CoW".to_string(), false)
        );

        let ws_fallback = WorkstreamDto {
            name: "fallback-stream".into(),
            scope: "Fallback branch".into(),
            persistence: "one_off".into(),
            state: "running".into(),
            write_mode: "worktree".into(),
            worktree_ref: Some("git-worktree://ws-1".into()),
            cron_binding: None,
            updated_at: String::new(),
        };
        assert_eq!(
            workstream_isolation_badge(&ws_fallback, &[]),
            ("CoW".to_string(), true)
        );

        assert_eq!(
            process_isolation_badge("git_worktree"),
            ("CoW".to_string(), true)
        );
        assert_eq!(
            process_isolation_badge("shared_queue"),
            ("Shared".to_string(), false)
        );
    }

    #[test]
    fn bay_header_slot_numbers_and_notch_clamping_format_cleanly() {
        assert_eq!(format_slot_number(0), "01");
        assert_eq!(format_slot_number(8), "09");
        assert_eq!(format_slot_number(11), "12");
        assert_eq!(format_bay_title("alan", Some(0)), "ALAN · BAY 01");
        assert_eq!(format_bay_title("Scratchpad", None), "SCRATCHPAD · BAY");
        assert_eq!(clamp_notch_offset(2.0, 800.0, 16.0), 20.0);
        assert_eq!(clamp_notch_offset(950.0, 800.0, 16.0), 780.0);
        assert_eq!(clamp_notch_offset(240.0, 800.0, 16.0), 240.0);
    }

    #[test]
    fn long_name_cartridges_preserve_root_first_and_clean_badges() {
        let long_ws_name =
            "multi-tenant-authentication-and-permission-boundary-refactor-workstream".to_string();
        let archived_ws = WorkstreamDto {
            name: "old-archived".into(),
            scope: "Done".into(),
            persistence: "persistent".into(),
            state: "archived".into(),
            write_mode: "read_only".into(),
            worktree_ref: None,
            cron_binding: None,
            updated_at: String::new(),
        };
        let active_ws = WorkstreamDto {
            name: long_ws_name.clone(),
            scope: "Refactor".into(),
            persistence: "persistent".into(),
            state: "sleeping".into(),
            write_mode: "worktree".into(),
            worktree_ref: Some("git-worktree://ws-long".into()),
            cron_binding: Some(CronStreamPolicyDto {
                workflow_id: "nightly".into(),
                max_consecutive_failures: 3,
                consecutive_failures: 0,
                compaction_threshold_tokens: None,
            }),
            updated_at: String::new(),
        };
        let project = test_project(vec![archived_ws, active_ws]);

        let mut inst = test_instance(true, false, Activity::Running, 0);
        inst.snap.processes.push(ProcessNode {
            pid: 42,
            agent_path: "/agent/42".into(),
            parent_pid: Some(1),
            status: "working".into(),
            isolation: "native_cow".into(),
            title: String::new(),
        });

        let cards = build_bay_cartridges_for_project(
            &project,
            Some(&inst),
            Some("boot-1"),
            Some("/agent/1"),
            false,
        );

        assert_eq!(cards.len(), 3);
        assert_eq!(cards[0].title, "Root");
        assert_eq!(cards[0].avatar_role, AvatarRole::Root);
        assert!(cards[0].is_focused);
        assert_eq!(cards[0].status_label, "running");

        assert_eq!(cards[1].title, long_ws_name);
        assert_eq!(cards[1].avatar_role, AvatarRole::Worker);
        assert_eq!(cards[1].status_label, "idle");
        assert_eq!(cards[1].isolation_tag.as_deref(), Some("CoW"));
        assert!(cards[1].git_worktree_fallback);

        assert_eq!(cards[2].title, "Proc 42 · #42");
        assert_eq!(cards[2].status_label, "running");
        assert_eq!(cards[2].isolation_tag.as_deref(), Some("CoW"));
        assert!(!cards[2].git_worktree_fallback);
    }

    #[test]
    fn resolve_bay_agent_choice_scopes_strictly_to_active_bay_cartridges() {
        let mut proj_a = test_project(Vec::new());
        proj_a.project_key = "proj-a".into();
        let mut inst_a = test_instance(true, false, Activity::Idle, 0);
        inst_a.candidate.status.boot_id = "boot-a".into();
        inst_a.snap.root_agent = "/agent/root".into();

        let mut proj_b = test_project(Vec::new());
        proj_b.project_key = "proj-b".into();
        let mut inst_b = test_instance(true, false, Activity::Idle, 0);
        inst_b.candidate.status.boot_id = "boot-b".into();
        inst_b.snap.root_agent = "/agent/root".into();
        inst_b.snap.processes.push(ProcessNode {
            pid: 9,
            agent_path: "/agent/9".into(),
            parent_pid: Some(1),
            status: "working".into(),
            isolation: "native_cow".into(),
            title: "worker".into(),
        });

        let cards_b = build_bay_cartridges_for_project(
            &proj_b,
            Some(&inst_b),
            Some("boot-a"),
            Some("/agent/root"),
            false,
        );
        // Both scoped and bare `/agent/root` resolve to `boot-b`, never `boot-a`.
        assert_eq!(
            resolve_bay_agent_choice(&cards_b, "boot-b::/agent/root"),
            Some(("boot-b".into(), "/agent/root".into()))
        );
        assert_eq!(
            resolve_bay_agent_choice(&cards_b, "/agent/root"),
            Some(("boot-b".into(), "/agent/root".into()))
        );
        assert_eq!(
            resolve_bay_agent_choice(&cards_b, "boot-b::/agent/9"),
            Some(("boot-b".into(), "/agent/9".into()))
        );
        // Rejects instance keys belonging to a different project's bay.
        assert_eq!(
            resolve_bay_agent_choice(&cards_b, "boot-a::/agent/root"),
            None
        );
    }
}

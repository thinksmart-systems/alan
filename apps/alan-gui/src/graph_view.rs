//! Live Process & `routefs` topology view drawn via `nsh_core::canvas(Painter)`
//! with clickable process node cards and route log handoff trace.

use nsh_core::prelude::*;

use crate::canvas::reading;
use crate::components::{
    BtnSize, MONO, Tone, body, button_sized, caption, column, divider_h, hairline, ink, list_row,
    mono, path, row, section, small, status, sunken,
};
use crate::model::{ProcessNode, RouteEdge};
use crate::state::Store;

pub fn render(store: Store) -> View {
    let topology_section = column()
        .gap(px(10.0))
        .child(
            row()
                .child(section("Process & Route Topology"))
                .child(view().flex_1())
                .child(caption("/agent + /proc + /mnt/route/log")),
        )
        .child(
            view()
                .h(move || {
                    let count = store
                        .focused()
                        .map(|i| i.snap.processes.len().saturating_sub(1))
                        .unwrap_or(0);
                    px((count.max(1) as f32 * 56.0 + 48.0).clamp(210.0, 460.0))
                })
                .rounded(px(10.0))
                .border_1()
                .border_color(ink::line_strong())
                .bg(ink::well())
                .shadow(sunken())
                .child(
                    canvas(move || {
                        let snap = store.focused().map(|i| i.snap).unwrap_or_default();
                        paint_topology(&snap.processes, &snap.routes, &snap.agent)
                    })
                    .w_full()
                    .h_full(),
                ),
        );

    let processes = move || {
        store
            .focused()
            .map(|i| {
                let fk = i.key().to_string();
                i.snap
                    .processes
                    .into_iter()
                    .map(|p| (fk.clone(), p))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    let routes = move || {
        store
            .focused()
            .map(|i| {
                let fk = i.key().to_string();
                i.snap
                    .routes
                    .into_iter()
                    .enumerate()
                    .map(|(idx, r)| (fk.clone(), idx, r))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };

    let node_section = column()
        .gap(px(0.0))
        .child(view().pb(px(8.0)).child(section("Agent Processes")))
        .child(divider_h())
        .child(when(
            move || processes().is_empty(),
            || {
                view()
                    .py(px(12.0))
                    .child(small("Only the root process is visible right now."))
            },
        ))
        .child(each(processes, Clone::clone, move |node, idx| {
            let (_, n) = node.get();
            let target_agent = n.agent_path.clone();
            let target_click = target_agent.clone();
            column()
                .gap(px(0.0))
                .child(when(move || idx.get() > 0, hairline))
                .child(
                    list_row(
                        move || {
                            store
                                .focused()
                                .is_some_and(|i| i.agent_path() == target_agent)
                        },
                        move || {
                            if let Some(key) = store.focus.get_untracked() {
                                store.focus_agent(&key, target_click.clone());
                            }
                        },
                    )
                    .flex_row()
                    .items_center()
                    .py(px(10.0))
                    .child(
                        column()
                            .gap(px(2.0))
                            .child(
                                row()
                                    .gap(px(8.0))
                                    .child(
                                        body(format!("{} #{}", n.title, n.pid))
                                            .font_weight(FontWeight::MEDIUM),
                                    )
                                    .child(status(move || n.status.clone())),
                            )
                            .child(path(format!("{} · {}", n.agent_path, n.isolation))),
                    )
                    .child(view().flex_1())
                    .child(button_sized(
                        "Dive in",
                        Tone::Plain,
                        BtnSize::Xs,
                        move || {
                            if let Some(key) = store.focus.get_untracked() {
                                store.focus_agent(&key, n.agent_path.clone());
                            }
                        },
                    )),
                )
        }));

    let route_section = column()
        .gap(px(0.0))
        .child(view().pb(px(8.0)).child(section("Route Log")))
        .child(divider_h())
        .child(when(
            move || routes().is_empty(),
            || {
                view().py(px(12.0)).child(small(
                    "No /mnt/route/log handoffs recorded in this session.",
                ))
            },
        ))
        .child(each(routes, Clone::clone, |edge, idx| {
            let (_, _, e) = edge.get();
            column()
                .gap(px(0.0))
                .child(when(move || idx.get() > 0, hairline))
                .child(
                    row()
                        .py(px(9.0))
                        .gap(px(8.0))
                        .child(mono(format!("{} → {}", e.from, e.to)))
                        .child(view().flex_1())
                        .child(small(e.label)),
                )
        }));

    let body_view = column()
        .gap(px(22.0))
        .py(px(22.0))
        .child(topology_section)
        .child(node_section)
        .child(route_section);

    view()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .child(scroll().flex_1().min_h(px(0.0)).child(reading(body_view)))
}

fn paint_topology(processes: &[ProcessNode], routes: &[RouteEdge], active_agent: &str) -> Painter {
    let mut p = Painter::new();
    // Subtle architectural grid dots
    p = p.fill_color(ink::line_strong());
    for gx in (24..680).step_by(28) {
        for gy in (20..216).step_by(28) {
            p = p
                .begin_path()
                .arc(gx as f32, gy as f32, 0.9, 0.0, std::f32::consts::TAU)
                .fill();
        }
    }

    if processes.is_empty() {
        return p
            .font("500 13px Go Mono")
            .fill_color(ink::muted())
            .fill_text("No /proc nodes discovered yet", 28.0, 114.0);
    }

    let root = &processes[0];
    let children = &processes[1..];
    let child_rows = children.len().max(1);
    let rx = 64.0f32;
    let ry = ((child_rows as f32 * 56.0 + 48.0).clamp(210.0, 460.0) - 44.0) * 0.5;
    let cx = 360.0f32;

    // Draw parent -> child bezier wires cleanly without vertical overlap
    for (idx, child) in children.iter().enumerate() {
        let cy = 24.0 + (idx as f32) * 56.0;
        let is_active = child.agent_path == active_agent;
        p = p
            .begin_path()
            .move_to(rx + 152.0, ry + 22.0)
            .bezier_curve_to(
                point(px(rx + 215.0), px(ry + 22.0)),
                point(px(cx - 75.0), px(cy + 22.0)),
                point(px(cx), px(cy + 22.0)),
            )
            .line_width(if is_active { 2.4 } else { 1.5 })
            .stroke_color(if is_active {
                ink::klein()
            } else {
                ink::line_strong()
            })
            .stroke();

        p = draw_node(p, cx, cy, child, is_active);
    }

    if children.is_empty() {
        let hy = ry;
        let hint_rect = bounds(point(px(cx), px(hy)), size(px(196.0), px(44.0)));
        p = p
            .begin_path()
            .move_to(rx + 152.0, ry + 22.0)
            .line_to(cx, hy + 22.0)
            .line_width(1.2)
            .line_dash(&[Points(4.0), Points(4.0)])
            .stroke_color(ink::line_strong())
            .stroke()
            .line_dash(&[])
            .fill_color(ink::well())
            .fill_rect(cx, hy, 196.0, 44.0)
            .line_width(1.0)
            .stroke_color(ink::line())
            .stroke_rect(hint_rect)
            .font("400 11px Go Mono")
            .fill_color(ink::muted())
            .fill_text("No child subagents", cx + 18.0, hy + 26.0);
    }

    // Root node on the left
    p = draw_node(p, rx, ry, root, root.agent_path == active_agent);

    if !routes.is_empty() {
        let summary = format!("{} routefs event(s)", routes.len());
        p = p
            .font("500 11px Go Mono")
            .fill_color(ink::muted())
            .fill_text(&summary, 520.0, 26.0);
    }
    let _ = MONO;
    p
}

fn draw_node(p: Painter, x: f32, y: f32, node: &ProcessNode, active: bool) -> Painter {
    let w = 152.0f32;
    let h = 42.0f32;
    let fill = if active {
        ink::klein_wash()
    } else {
        ink::card()
    };
    let border = if active {
        ink::klein()
    } else {
        ink::line_strong()
    };
    let dot = match node.status.as_str() {
        "running" => ink::run(),
        "exited" => ink::faint(),
        _ => ink::wait(),
    };
    let box_rect = bounds(point(px(x), px(y)), size(px(w), px(h)));
    p.shadow(
        crate::components::hexa(0x2a201022),
        px(6.0),
        point(px(0.0), px(2.0)),
    )
    .fill_color(fill)
    .fill_rect(x, y, w, h)
    .shadow(
        crate::components::ink::clear(),
        px(0.0),
        point(px(0.0), px(0.0)),
    )
    .line_width(1.0)
    .stroke_color(crate::components::hexa(0xffffffd8))
    .begin_path()
    .move_to(x + 1.0, y + 1.0)
    .line_to(x + w - 1.0, y + 1.0)
    .stroke()
    .line_width(if active { 2.0 } else { 1.0 })
    .stroke_color(border)
    .stroke_rect(box_rect)
    .begin_path()
    .arc(x + 14.0, y + 21.0, 4.0, 0.0, std::f32::consts::TAU)
    .fill_color(dot)
    .fill()
    .font("600 12px Go Mono")
    .fill_color(ink::text())
    .fill_text(&format!("{} #{}", node.title, node.pid), x + 26.0, y + 18.0)
    .font("400 10px Go Mono")
    .fill_color(ink::muted())
    .fill_text(
        &format!("{} · {}", node.status, node.isolation),
        x + 26.0,
        y + 33.0,
    )
}

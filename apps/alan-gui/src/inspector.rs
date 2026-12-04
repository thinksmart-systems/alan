//! Right drawer: alan9 X-Ray. Collapsed by default; every tile names the
//! namespace file it reads (never a host backing path).

use nsh_core::prelude::*;

use crate::components::{Tone, button, card, column, ink, mono, path, row, section, small};
use crate::model::{compact_secs, compact_tokens};
use crate::state::Store;
use crate::tactile;

pub fn render(store: Store) -> View {
    let lines = move || xray_lines(store);
    let body = column()
        .gap(px(8.0))
        .p(px(12.0))
        .child(when(
            move || store.focused().is_none(),
            || {
                card()
                    .p(px(10.0))
                    .child(small("Attach an instance to inspect its namespace."))
            },
        ))
        .child(each(
            lines,
            |(title, _, _): &(String, String, String)| title.clone(),
            move |line, _| {
                card()
                    .p(px(10.0))
                    .gap(px(3.0))
                    .child(
                        row()
                            .child(small(move || line.get().0))
                            .child(view().flex_1())
                            .child(when(
                                move || line.get().0 == "Terminal handoff",
                                move || button("Copy", Tone::Quiet, move || store.copy_attach()),
                            )),
                    )
                    .child(mono(move || line.get().1))
                    .child(path(move || line.get().2))
            },
        ));
    let drawer = view()
        .flex()
        .flex_col()
        .w(px(300.0))
        .flex_shrink(0.0)
        .bg(ink::sidebar())
        .border_l_1()
        .border_color(ink::line())
        .child(
            row()
                .h(px(52.0))
                .px(px(16.0))
                .border_b_1()
                .border_color(ink::line())
                .child(section("alan9 X-Ray"))
                .child(view().flex_1())
                .child(button("Close", Tone::Quiet, move || {
                    store.xray_open.set(false)
                })),
        )
        .child(scroll().flex_1().min_h(px(0.0)).child(body));
    tactile::reveal(drawer, 20.0, 0.0, None, tactile::DRAWER_MS, false)
}

/// (title, value, namespace source) rows for the focused instance.
fn xray_lines(store: Store) -> Vec<(String, String, String)> {
    let Some(i) = store.focused() else {
        return Vec::new();
    };
    let agent = i.agent_path();
    let mut rows = vec![
        (
            "Agent Process".into(),
            format!("{agent} · {}", i.snap.activity.label()),
            format!("{agent}/machine/ui/activity"),
        ),
        (
            "Queue".into(),
            format!(
                "{} queued{}",
                i.snap.queue_pending,
                if i.snap.housekeeping {
                    " · updating memory"
                } else {
                    ""
                }
            ),
            format!("{agent}/machine/ui/queue"),
        ),
    ];
    if let Some(u) = &i.snap.usage {
        let pct = (u.context_tokens * 100)
            .checked_div(u.context_window)
            .unwrap_or(0);
        rows.push((
            "Context".into(),
            format!(
                "{pct}% · {}/{}",
                compact_tokens(u.context_tokens),
                compact_tokens(u.context_window)
            ),
            format!("{agent}/machine/ui/usage"),
        ));
    } else {
        rows.push((
            "Context".into(),
            "unpublished".into(),
            format!("{agent}/machine/ui/usage"),
        ));
    }
    if let Some(b) = &i.snap.budget {
        rows.push((
            "Task budget (caps)".into(),
            format!(
                "{}/{} · {}/{} tools · {}/{} calls",
                compact_secs(b.elapsed_secs),
                compact_secs(b.max_secs),
                b.tool_calls,
                b.max_tool_calls,
                b.model_calls,
                b.max_model_calls
            ),
            format!("{agent}/machine/ui/budget"),
        ));
    }
    rows.push((
        "Pending requests".into(),
        i.snap.requests.len().to_string(),
        format!("{agent}/requests"),
    ));
    rows.push((
        "Actions".into(),
        format!(
            "{} recent · {} running",
            i.snap.actions.len(),
            i.snap.actions.iter().filter(|a| a.running()).count()
        ),
        format!("{agent}/actions"),
    ));
    let grants = if i.snap.grants.is_empty() {
        "none visible".to_string()
    } else {
        i.snap.grants.join("\n")
    };
    rows.push((
        "Mounts & grants".into(),
        grants,
        "/mnt/host-mount/grants".into(),
    ));
    rows.push((
        "Terminal handoff".into(),
        i.attach_command(),
        "host.json · validated runtime dir".into(),
    ));
    rows
}

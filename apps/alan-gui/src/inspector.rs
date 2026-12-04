//! Right rail: alan9 X-Ray. Collapsed by default; shows what each panel cites.

use nsh_base::theme;
use nsh_core::prelude::*;

use crate::components::{column, mono, muted, section_title, source};
use crate::model::{compact_secs, compact_tokens};
use crate::state::Store;

pub fn render(store: Store) -> View {
    let lines = move || xray_lines(store);
    column()
        .w(px(270.0))
        .flex_shrink(0.0)
        .p_3()
        .gap(px(8.0))
        .border_l_1()
        .border_color(move || theme().border)
        .child(section_title("alan9 X-Ray"))
        .child(when(
            move || store.focused().is_none(),
            || muted("Attach an instance to inspect its namespace."),
        ))
        .child(each(
            lines,
            |(title, _, _): &(String, String, String)| title.clone(),
            |line, _| {
                column()
                    .gap(px(1.0))
                    .child(muted(move || line.get().0))
                    .child(mono(move || line.get().1))
                    .child(source(move || line.get().2))
            },
        ))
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

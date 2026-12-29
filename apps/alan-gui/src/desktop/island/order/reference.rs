//! A self-contained, read-only reference. No resolver, ambient access or model call.
use super::*;
use crate::desktop::agents_monitor::digest;
use crate::state::Link;
use serde_json::{Value, json};

#[derive(Clone, PartialEq)]
pub(super) struct Destination {
    boot: String,
    agent: String,
    label: String,
    epoch: u64,
}

fn destination(store: Store) -> Option<Destination> {
    store.with_focused(|i| {
        (i.link == Link::Live
            && i.snap_current()
            && i.snap.child_issue.is_none()
            && !i
                .snap
                .processes
                .iter()
                .any(|p| p.agent_path == i.snap.agent && p.status == "exited"))
        .then(|| Destination {
            boot: i.key().to_owned(),
            agent: i.agent_path(),
            label: i.label(),
            epoch: i.focus_epoch,
        })
    })?
}

pub(super) fn preview(store: Store, page: Signal<Page>) {
    if let Some(target) = destination(store) {
        page.set(Page::Preview(target));
    } else {
        store.toast.set(Some((
            "Select a live Agent before attaching a comparison".into(),
            false,
        )));
    }
}

fn inputs(snapshot: &OrderInspection, entry: &AgentEntry) -> Value {
    json!({
        "boot": entry.instance_key, "agent": entry.agent_path,
        "unfiltered_position":snapshot.captured_position(entry),
        "instance": entry.instance_label, "state": entry.state.label(),
        "rank": entry.state.priority_rank(), "pending": entry.pending_requests,
        "requests_complete": entry.evidence.complete,
        "effect_revision":entry.effects.as_ref().map(|e|e.revision()),
        "unknown_tool_effect":entry.effects.as_ref().map(|_|entry.unknown()),
        "unknown_first":entry.personal,
    })
}

pub(super) fn review(
    store: Store,
    snapshot: OrderInspection,
    target: Destination,
    page: Signal<Page>,
) -> View {
    let selected = std::iter::once(&snapshot.first)
        .chain(snapshot.second.as_ref())
        .collect::<Vec<_>>();
    let decision = snapshot
        .second
        .as_ref()
        .map(|b| snapshot.first.order_against(b).1);
    // Whitelist the displayed facts. AgentEntry also carries private previews.
    let data = json!({
        "definition": "monitor.order", "revision": ORDER_REVISION.as_str(),
        "build": provenance(), "path": ORDER_PATH, "rust": ORDER_SOURCE,
        "captured_order": selected.iter().map(|r|inputs(&snapshot,r)).collect::<Vec<_>>(),
        "coverage":"Selected rows only. Positions are before filtering. Other rows and later updates are not included.",
        "decision": decision,
        "external_outcomes": if selected.iter().all(|e|e.effects.is_some()) {"tracked_tool_flags_only"}else{"unavailable"},
    })
    .to_string();
    let payload = format!("Monitor selection (frozen data, no live access)\n{data}");
    if payload.len() > 16384 {
        return view().child(small("Comparison exceeds 16 KiB. Nothing attached."));
    }
    let id = digest(&payload);
    let recipient = format!("{} · {} · boot {}", target.label, target.agent, target.boot);
    let tip = format!(
        "Frozen Monitor selection · {} · {} row(s)",
        &id[..8],
        selected.len()
    );
    let mut pair = column();
    for entry in selected {
        pair = pair.child(facts(entry))
    }
    let attach = move || {
        let current = store
            .desktop
            .monitor_order
            .with_untracked(|v| v.as_ref() == Some(&snapshot));
        if !current
            || untracked(|| destination(store)).as_ref() != Some(&target)
            || store
                .draft
                .with_untracked(|t| t.trim_start().starts_with(['!', '/']))
        {
            store.toast.set(Some((
                "Comparison, destination or draft changed. Review again in a chat.".into(),
                false,
            )));
            page.set(Page::Summary);
            return;
        }
        let scope = crate::canvas::live_scope_key(store);
        let mut added = false;
        store.composer_chips.update(|c| {
            added = c.add_named_reference(
                &scope,
                payload.clone(),
                format!("Monitor · {}", &id[..8]),
                tip.clone(),
            )
        });
        store.toast.set(Some((
            if added {
                "Selection attached to draft"
            } else {
                "Selection already attached"
            }
            .into(),
            false,
        )));
        page.set(Page::Summary);
    };
    column()
        .gap(px(6.))
        .min_w(px(0.))
        .child(small(format!("Draft for {recipient}")).selectable(true))
        .child(pair)
        .child(caption(
            "Sending later shares selected facts and Rust source with this Agent and its model.",
        ))
        .child(button_sized(
            "Attach to draft",
            Tone::Plain,
            BtnSize::Xs,
            attach,
        ))
        .child(mono_small(data).selectable(true))
}

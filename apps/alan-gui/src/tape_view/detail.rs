//! A single detail surface for inline and wide reading.
use super::*;

pub(super) fn recovery(store: Store) -> View {
    let link = computed(move || {
        store
            .with_focused(|i| {
                if !i.snap_current() {
                    return None;
                }
                let history = i.snap.history.as_ref()?;
                let source = history.source_rollout_id.as_ref()?;
                let current = history.current_rollout_id.as_ref()?;
                Some(format!("Recovered dialogue · {source} → {current}"))
            })
            .flatten()
    });
    view().child(when(
        move || link.get().is_some(),
        move || caption(move || link.get().unwrap_or_default()).selectable(true),
    ))
}

pub(super) fn affected(rows: &[TapeFrame], index: usize) -> String {
    let mut inputs = rows
        .iter()
        .filter(|f| f.kind == TapeKind::Input && f.index > index && f.rollback_turns.is_some());
    let mut titles = inputs
        .by_ref()
        .take(2)
        .map(|f| format!("#{} {}", f.index, crate::state::preview(&f.summary, 32)))
        .collect::<Vec<_>>();
    let rest = inputs.count();
    if rest > 0 {
        titles.push(format!("+{rest} more"));
    }
    titles.join(" · ")
}

// Adjacency and matching titles are insufficient to join a follow-up.
fn sources<'a>(rows: &'a [TapeFrame], output: &TapeFrame) -> Vec<&'a TapeFrame> {
    if output.kind != TapeKind::Output {
        return vec![];
    }
    let mut ids = std::collections::HashSet::new();
    let mut result = Vec::new();
    for id in output.submission_id.iter().chain(&output.related) {
        if !ids.insert(id) {
            continue;
        }
        let mut matches = rows
            .iter()
            .filter(|f| f.kind == TapeKind::Input && f.submission_id.as_ref() == Some(id));
        if let Some(f) = matches.next()
            && matches.next().is_none()
            && f.index < output.index
        {
            result.push(f);
        }
    }
    result.sort_by_key(|f| f.index);
    result
}

pub(super) fn render(store: Store, scope: String, frame: TapeFrame, split: bool) -> View {
    let idx = frame.index;
    let mut detail = column()
        .ml(px(if split { 0. } else { 24. }))
        .mb(px(10.))
        .p(px(10.))
        .gap(px(8.))
        .rounded(px(crate::components::R_MD))
        .border_1()
        .border_color(ink::line)
        .bg(ink::well)
        .child(section(format!("#{idx:03} · {}", frame.label)))
        .child(caption(move || {
            let later = store
                .with_focused(|i| {
                    i.snap
                        .tape_frames
                        .last()
                        .map_or(0, |f| f.index.saturating_sub(idx))
                })
                .unwrap_or_default();
            format!("Through #{idx} · {later} later records")
        }));
    if store.desktop.reading_tile.is_none()
        && matches!(frame.kind, TapeKind::Input | TapeKind::Output)
    {
        let target = scope.clone();
        detail = detail.child(button_sized(
            "Show in Chat ↗",
            Tone::Quiet,
            BtnSize::Xs,
            move || navigation::jump(store, &target, idx, StageTab::Conversation),
        ));
        if let Some(i) = store.focused().filter(|i| tape_scope(i) == scope) {
            for input in sources(&i.snap.tape_frames, &frame) {
                let target = scope.clone();
                let id = input.index;
                detail = detail.child(button_sized(
                    format!(
                        "Input #{id} · {} ↗",
                        crate::state::preview(&input.summary, 26)
                    ),
                    Tone::Plain,
                    BtnSize::Xs,
                    move || navigation::jump(store, &target, id, StageTab::Conversation),
                ));
            }
        }
    }
    if frame.is_command && store.desktop.reading_tile.is_none() {
        detail = detail.child(button_sized(
            "Edit in Composer",
            Tone::Quiet,
            BtnSize::Sm,
            move || {
                if let Err(msg) = edit_command(store, &scope, idx) {
                    store.toast.set(Some((msg.into(), false)));
                }
            },
        ));
    }
    if let Some(id) = frame.checkpoint_id {
        detail = detail.child(caption(format!("Checkpoint {id}")).selectable(true));
    }
    // Checkpoint changes go through the revision-bound preview above the list.
    detail = detail
        .child(hairline())
        .child(mono(frame.body).selectable(true));
    tactile::reveal(detail, 0., -4., None, tactile::EXPAND_MS, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::parse_tape_frames;
    #[test]
    fn related_inputs_are_explicit_ordered_and_unambiguous() {
        let rows=parse_tape_frames(br#"{"kind":"message","role":"user","submission_id":"A","content":"initial"}
{"kind":"message","role":"user","submission_id":"B","content":"steer"}
{"kind":"message","role":"user","content":"also here"}
{"kind":"message","role":"assistant","submission_id":"B","related_submission_ids":["A","B","unknown"],"content":"report"}
{"kind":"message","role":"assistant","content":"no link"}"#,8);
        assert_eq!(sources(&rows, &rows[3]), vec![&rows[0], &rows[1]]);
        assert!(sources(&rows, &rows[4]).is_empty());
        assert_eq!(sources(&rows[1..], &rows[3]), vec![&rows[1]]);
        let mut dup = rows.clone();
        dup.push(rows[0].clone());
        assert_eq!(sources(&dup, &rows[3]), vec![&rows[1]]);
    }

    #[test]
    fn preview_excludes_previously_removed_inputs() {
        let rows = parse_tape_frames(
            br#"{"kind":"checkpoint"}
{"kind":"message","role":"user","content":"removed"}
{"kind":"rollback","turns":1}
{"kind":"message","role":"user","content":"current"}"#,
            8,
        );
        assert_eq!(affected(&rows, 1), "#4 current");
    }
}

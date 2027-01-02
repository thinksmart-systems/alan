use super::*;
use crate::model::ActionReceipt;

pub(super) fn partition(
    frames: &[TapeFrame],
    rows: Vec<ActionReceipt>,
) -> (Vec<ActionReceipt>, Vec<ActionReceipt>) {
    let inputs: std::collections::HashSet<_> =
        frames.iter().filter_map(|f| f.input_number).collect();
    rows.into_iter()
        .partition(|r| r.input_number.is_some_and(|n| inputs.contains(&n)))
}

pub(super) fn receipt(store: Source, scope: String, a: ActionReceipt) -> View {
    let link = |label: &'static str, file: &'static str| {
        let scope = scope.clone();
        let id = a.id.clone();
        let run = a.child_run.clone();
        button_sized(label, Tone::Quiet, BtnSize::Xs, move || {
            if let Some(i) = store.current().filter(|i| {
                tape_scope(i) == scope
                    && i.snap
                        .actions
                        .iter()
                        .any(|r| r.id == id && r.child_run == run)
            }) {
                store.host.browse(
                    i.key().to_owned(),
                    format!("{}/actions/{id}/{file}", i.snap.agent),
                );
            } else {
                store.host.toast.set(Some((
                    "Action source changed. Select it again.".into(),
                    false,
                )));
            }
        })
    };
    let mut detail = format!("{} · {}", a.id, a.name);
    if let Some(cmd) = &a.command
        && cmd != &a.title
    {
        detail.push('\n');
        detail.push_str(cmd);
    }
    let mut evidence = row().min_w(px(0.)).flex_1().gap(px(6.)).flex_wrap();
    if let Some((pid, run)) = &a.child_run {
        detail.push_str(&format!("\nRun {run}"));
        evidence = evidence.child(
            mono_small(format!("#{} · {}", pid, a.id))
                .tooltip(crate::desktop::hint(move || detail.clone())),
        );
    } else {
        evidence = evidence.child(small(detail).min_w(px(0.)).flex_1().truncate());
    }
    if let Some(result) = a.evaluation
        && store.current().is_some_and(|i| {
            tape_scope(&i) == scope
                && store
                    .host
                    .with_focused(|active| tape_scope(active) == scope)
                    == Some(true)
        })
        && let Some(action) = crate::desktop::island::review_evaluation(store.host, result)
    {
        evidence = evidence.child(action);
    }
    if a.child_reply.is_some() {
        evidence = evidence.child(link("Output ↗", "output"));
    }
    // The detail belongs to this event. Keep the Agent rail continuous
    // even if the receipt wraps in a narrow Tile.
    row()
        .items_stretch()
        .gap(px(0.))
        .pl(px(72.))
        .child(view().w(px(1.5)).flex_shrink_0().bg(ink::line_strong))
        .child(view().w(px(22.5)).flex_shrink_0())
        .child(evidence.child(link("Result ↗", "result")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{parse_tape, parse_tape_frames, tag_current_turn_actions};
    #[test]
    fn repeated_text_and_missing_ids_do_not_reassign_history() {
        let old = "{\"kind\":\"message\",\"role\":\"user\",\"content\":\"repeat\"}\n";
        let new = "{\"kind\":\"message\",\"role\":\"user\",\"content\":\"repeat\",\"submission_id\":\"s\"}\n";
        let head = format!("{old}not-json\n{{\"kind\":\"checkpoint\"}}\n");
        let tape = format!("{head}{new}");
        let events = format!(
            "tape:{}\naction:a1\ntape:{}\naction:a2\n",
            head.len(),
            new.len()
        );
        let mut rows =
            ["a1", "a2"].map(|id| ActionReceipt::from_files(id, "read", "completed", "{}"));
        tag_current_turn_actions(&mut rows, tape.as_bytes(), events.as_bytes());
        let frames = parse_tape_frames(tape.as_bytes(), 1);
        let messages = parse_tape(tape.as_bytes(), 2);
        assert_eq!(messages[0].frame, Some(1));
        assert_eq!(messages[1].frame, Some(frames[0].index));
        assert_eq!(frames[0].input_number, Some(2));
        let (assigned, other) = partition(&frames, rows.to_vec());
        assert_eq!(assigned, [rows[1].clone()]);
        assert_eq!(other, [rows[0].clone()]);
        assert_eq!(other[0].input_number, None);
        assert_eq!(partition(&[], rows.to_vec()).1, rows);
    }
}

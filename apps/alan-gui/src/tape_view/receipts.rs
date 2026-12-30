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

pub(super) fn receipt(store: Store, scope: String, a: ActionReceipt) -> View {
    let input = a
        .input_number
        .map_or_else(|| "Unassigned".into(), |n| format!("Input {n}"));
    let id = a.id.clone();
    let mut detail = format!("{} · {}", a.id, a.name);
    if let Some(cmd) = &a.command
        && cmd != &a.title
    {
        detail.push('\n');
        detail.push_str(cmd);
    }
    let handoff = if a.child_run.is_some() {
        handoffs::receipt(store, &scope, &a.id)
    } else {
        view()
    };
    row()
        .flex_wrap()
        .pl(px(28.))
        .gap(px(8.))
        .py(px(2.))
        .child(caption(input))
        .child(
            small(a.title.clone())
                .flex_1()
                .min_w(px(0.))
                .truncate()
                .tooltip(crate::desktop::hint(move || detail.clone())),
        )
        .child(handoff)
        .child(caption(a.status.clone()).text_color(if a.failed() {
            ink::danger
        } else {
            ink::muted
        }))
        .child(button_sized(
            "Result ↗",
            Tone::Quiet,
            BtnSize::Xs,
            move || {
                if let Some(i) = store
                    .visible_agent()
                    .filter(|i| tape_scope(i) == scope && i.snap.actions.iter().any(|r| r.id == id))
                {
                    store.browse(
                        i.key().to_owned(),
                        format!("{}/actions/{id}/result", i.snap.agent),
                    );
                } else {
                    store.toast.set(Some((
                        "Action source changed. Select it again.".into(),
                        false,
                    )));
                }
            },
        ))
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

use super::*;

const STRATEGIES: [&str; 3] = ["ordered", "quota_aware", "calibrated_first"];
const TITLES: [&str; 3] = ["Ordered", "Quota aware", "Calibrated first"];
fn index(pool: &Value) -> usize {
    STRATEGIES
        .iter()
        .position(|v| pool["strategy"] == *v)
        .unwrap_or_default()
}
pub(super) fn strategy(pool: &Value) -> &'static str {
    TITLES[index(pool)]
}
pub(super) fn summary(p: &Value) -> String {
    let count = entries(p).len();
    format!(
        "{} · {count} {}",
        strategy(p),
        if count == 1 { "route" } else { "routes" }
    )
}
fn entries(p: &Value) -> &[Value] {
    p["candidates"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}
fn reorder(draft: Signal<Value>, i: usize, offset: isize) {
    draft.update(|p| {
        if let Some(cs) = p["candidates"].as_array_mut()
            && i < cs.len()
        {
            let end = i.saturating_add_signed(offset).min(cs.len() - 1);
            let moved = cs.remove(i);
            cs.insert(end, moved);
        }
    });
}
pub(super) fn routes(p: &Value, draft: Option<Signal<Value>>) -> View {
    let mut list = column().gap(px(0.)).child(hairline());
    let cs = entries(p);
    for (i, c) in cs.iter().enumerate() {
        let a = account_name(c["account"].as_str().unwrap_or_default());
        let m = model_name(c["model"].as_str().unwrap_or_default());
        let mut line = row().h(px(52.)).px(px(3.));
        if let Some(d) = draft {
            line = line.child(
                view()
                    .cursor_pointer()
                    .p(px(3.))
                    .tooltip(crate::desktop::hint("Drag to reorder"))
                    .on_pan_end(move |e: &PanEvent| {
                        if !e.cancelled {
                            reorder(d, i, (e.translation.y.0 / 53.).round() as isize)
                        }
                    })
                    .child(line_glyph(
                        "M8 4v2M16 4v2M8 11v2M16 11v2M8 18v2M16 18v2",
                        ink::muted,
                        true,
                    )),
            );
        }
        line = line
            .child(caption(format!("{:02}", i + 1)).font_family(MONO))
            .child(symbol(&m))
            .child(
                column()
                    .gap(px(0.))
                    .min_w(px(0.))
                    .flex_1()
                    .child(body(m).truncate().font_weight(FontWeight::MEDIUM))
                    .child(
                        small(if let Some(e) = c["reasoning_effort"].as_str() {
                            format!("{a} · {e}")
                        } else {
                            a
                        })
                        .truncate(),
                    ),
            );
        if let Some(d) = draft {
            for (delta, path, hint) in [
                (-1, "M5 16l7-7 7 7", "Move up"),
                (1, "M5 9l7 7 7-7", "Move down"),
                (0, "M5 5l14 14M19 5 5 19", "Remove"),
            ] {
                let disabled = (delta == -1 && i == 0) || (delta == 1 && i + 1 == cs.len());
                line = line.child(
                    view()
                        .p(px(5.))
                        .cursor_pointer()
                        .hover(|s| s.bg(ink::hover()))
                        .tooltip(crate::desktop::hint(hint))
                        .child(line_glyph(
                            path,
                            if disabled { ink::faint } else { ink::text },
                            true,
                        ))
                        .on_press(move || {
                            if delta == 0 {
                                d.update(|p| {
                                    if let Some(cs) = p["candidates"].as_array_mut()
                                        && i < cs.len()
                                    {
                                        cs.remove(i);
                                    }
                                })
                            } else if !disabled {
                                reorder(d, i, delta)
                            }
                        }),
                );
            }
        }
        list = list.child(line).child(hairline())
    }
    list
}

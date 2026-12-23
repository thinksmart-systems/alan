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
pub(super) fn routes(p: &Value) -> View {
    let mut list = column().gap(px(0.)).child(hairline());
    let cs = entries(p);
    for (i, c) in cs.iter().enumerate() {
        let a = account_name(c["account"].as_str().unwrap_or_default());
        let m = model_name(c["model"].as_str().unwrap_or_default());
        let line = row()
            .h(px(52.))
            .px(px(3.))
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
        list = list.child(line).child(hairline())
    }
    list
}

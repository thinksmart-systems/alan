use nsh_core::prelude::*;

use crate::components::{card, column, heading};
use crate::projection::FIXTURE;

pub(crate) fn render() -> View {
    let mut pane = column()
        .w(px(236.0))
        .flex_shrink(0.0)
        .child(heading("alan9 X-Ray"));
    for row in FIXTURE.inspector {
        pane = pane.child(card(*row));
    }
    pane
}

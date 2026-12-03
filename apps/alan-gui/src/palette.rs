use nsh_core::prelude::*;

use crate::components::{column, control, heading};
use crate::navigation::Section;

pub(crate) fn render(
    section: Signal<Section>,
    open: Signal<bool>,
    inspector_open: Signal<bool>,
    attach_open: Signal<bool>,
) -> View {
    let mut panel = column().child(heading("Command Palette"));
    for item in Section::ALL {
        panel = panel.child(control(item.title(), move || {
            section.set(item);
            open.set(false);
        }));
    }
    panel
        .child(control("Toggle alan9 X-Ray", move || {
            inspector_open.update(|value| *value = !*value);
            open.set(false);
        }))
        .child(control("Show alan attach preview", move || {
            attach_open.set(true);
            open.set(false);
        }))
        .child(control("Close palette · Esc", move || open.set(false)))
}

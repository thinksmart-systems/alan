//! Dock mini-map thumbnails for tiles on the scrolling desktop.

use nsh_core::prelude::*;

use crate::components::*;
use crate::model::Role;
use crate::state::Store;

use super::layout::Id;
use super::surface::{active, description, hint, target};
use super::{Target, instance};

// The thumbnail contains only geometry. Its text lives in the native hover overlay.
pub(super) fn mini(store: Store, id: Id, map: Signal<f32>, hidden: bool) -> View {
    let initial = target(store, id);
    let ns = matches!(initial, Target::Namespace(_));
    let blank = matches!(initial, Target::Blank(_));
    let selected = move || active(store, id) && store.scoped_has_multiple();
    let mut panel = column()
        .rounded(px(5.))
        .h(px(22.))
        .gap(px(0.))
        .bg(move || {
            if selected() {
                if is_dark() {
                    hex(0x253551)
                } else {
                    hex(0xdce6fd)
                }
            } else {
                ink::sidebar()
            }
        })
        .cursor_pointer()
        .border_1()
        .border_color(ink::line)
        .overflow_hidden()
        .tooltip(hint(move || description(store, &target(store, id))))
        .on_press(move || store.activate(id))
        .child(view().h(px(3.)).bg(ink::hover))
        .child(match initial {
            Target::Settings => row().justify_center().gap(px(3.)).mt(px(4.)).children(
                [0xb9c1cf, 0x274fb7, 0x303540].map(|c| {
                    view()
                        .w(relative(0.11))
                        .max_w(px(16.))
                        .h(px(8.))
                        .rounded(px(2.))
                        .bg(hex(c))
                }),
            ),
            Target::Quartermaster => row().justify_center().gap(px(2.)).mt(px(4.)).children(
                [0x274fb7, 0x3d8b6c, 0x8f99ad].map(|c| {
                    view()
                        .w(relative(0.18))
                        .max_w(px(14.))
                        .h(px(9.))
                        .rounded(px(2.))
                        .bg(hex(c))
                }),
            ),
            Target::Memory => {
                column()
                    .gap(px(2.))
                    .mt(px(3.))
                    .mx(px(8.))
                    .children([0.72f32, 0.54, 0.64].map(|w| {
                        view()
                            .w(relative(w))
                            .h(px(2.5))
                            .rounded(px(1.))
                            .bg(ink::accent)
                            .opacity(0.65)
                    }))
            }
            Target::ExternalWindow(_) => row().justify_center().mt(px(3.)).child(
                view()
                    .h(px(11.))
                    .w(relative(0.62))
                    .max_w(px(140.))
                    .rounded(px(2.5))
                    .bg(ink::accent_wash)
                    .border_1()
                    .border_color(ink::accent_border),
            ),
            _ if blank => row().justify_center().mt(px(3.)).child(
                view()
                    .h(px(10.))
                    .w(relative(0.28))
                    .max_w(px(125.))
                    .rounded(px(3.))
                    .border_1()
                    .border_color(ink::line_strong),
            ),
            _ => {
                let mut sketch = column().gap(px(2.)).mt(px(2.)).ml(px(11.));
                for (line, width) in [65., 103., 48.].into_iter().enumerate() {
                    sketch = sketch.child(
                        view()
                            .w(relative(if ns { 0.6 } else { 0.48 }))
                            .max_w(px(if ns { 500. } else { width }))
                            .h(px(1.5))
                            .bg(ink::muted)
                            .opacity(0.38)
                            .ml(relative(if ns {
                                if line == 1 { 0.12 } else { 0.07 }
                            } else {
                                0.
                            })),
                    );
                }
                if ns {
                    sketch.child(
                        view()
                            .absolute()
                            .bottom(px(1.))
                            .w_full()
                            .h(px(4.))
                            .bg(ink::accent_border()),
                    )
                } else {
                    sketch.child(
                        view()
                            .absolute()
                            .right(px(14.))
                            .bottom(px(1.))
                            .w(relative(0.35))
                            .max_w(px(96.))
                            .h(px(7.))
                            .border_1()
                            .border_color(ink::line),
                    )
                }
            }
        })
        .child(
            view()
                .absolute()
                .bottom(px(4.))
                .right(px(5.))
                .w(px(5.))
                .rounded(px(2.5))
                .h(px(5.))
                .bg(move || {
                    if let Target::Agent(k, p) = target(store, id)
                        && let Some(i) = instance(store, &k)
                    {
                        match i.agent_status(&p) {
                            "needs you" => return ink::wait(),
                            "running" => return ink::run(),
                            _ if !active(store, id)
                                && i.snap.messages.iter().any(|m| m.role == Role::Assistant) =>
                            {
                                return ink::accent();
                            }
                            _ => {}
                        }
                    }
                    ink::clear()
                }),
        );
    if hidden {
        panel = panel.w(px(32.)).opacity(0.65);
    } else {
        panel = panel
            .absolute()
            .top(px(4.))
            .left(move || px(store.scoped_dock_rect(id, map.get()).0))
            .w(move || px(store.scoped_dock_rect(id, map.get()).1));
    }
    panel
}

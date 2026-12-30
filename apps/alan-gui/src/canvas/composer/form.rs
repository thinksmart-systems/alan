//! Shared draft frame, tools and activity strip. Only the owner binds editor input.
use super::*;
pub(super) fn form(
    store: Store,
    display: Option<Store>,
    frame: ElementRef,
    draft_input: impl IntoElement,
) -> View {
    let is_cmd = move || store.draft.with(|s| s.trim_start().starts_with('!'));
    let chips_row = chips::chips_strip(store, move || chips::live_scope_key(store), true);
    column()
        .gap(px(0.))
        .child(decoration(store, display, shelf::render))
        .child(
            chips::style_composer_frame(composer_frame(), is_cmd)
                .element_ref(&frame)
                .on_file_drop(move |ev: &FileDropEvent| {
                    chips::handle_dropped_files(store, &ev.uris);
                })
                .child(chips_row)
                .child(
                    composer_text().child(
                        row()
                            .items_start()
                            .gap(px(6.))
                            .child(chips::shell_mode_badge(is_cmd))
                            .child(view().flex_1().min_w(px(0.)).child(draft_input)),
                    ),
                )
                .child(decoration(store, display, move |store| {
                    let running = move || {
                        store
                            .with_focused(|i| i.snap.activity == Activity::Running)
                            .unwrap_or(false)
                    };
                    composer_tools()
                        .gap(px(3.))
                        .child(
                            row()
                                .w(px(28.))
                                .h(px(28.))
                                .justify_center()
                                .rounded(px(R_SM))
                                .cursor_pointer()
                                .hover(|s| s.bg(ink::hover()))
                                .accessible(true)
                                .role(AccessibilityRole::Button)
                                .label("Mount a folder")
                                .tooltip(crate::desktop::hint(format!(
                                    "Mount a folder  {}",
                                    crate::platform_chrome::PlatformChrome::current()
                                        .shift_mod_key("M")
                                )))
                                .on_press(move || store.open_mount_picker())
                                .child(symbol(
                                    include_str!("../../../assets/iconmcp/plus.path"),
                                    ink::text,
                                )),
                        )
                        .child(approval_control(store, true))
                        .child(message::usage_footer(store))
                        .child(send::controls(store, running, is_cmd, frame))
                })),
        )
}

fn decoration<E: IntoElement + 'static>(
    store: Store,
    display: Option<Store>,
    build: impl Fn(Store) -> E + Copy + 'static,
) -> View {
    let Some(reader) = display else {
        return column().gap(px(0.)).child(build(store));
    };
    let pending = move || {
        store
            .with_focused(|i| i.link == Link::Live && !i.snap_current())
            .unwrap_or(false)
    };
    column()
        .gap(px(0.))
        .child(when(move || !pending(), move || build(store)))
        .child(when(pending, move || {
            column()
                .gap(px(0.))
                .pointer_events(PointerEvents::None)
                .child(build(reader))
        }))
}

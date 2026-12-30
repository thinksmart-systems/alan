//! A local redraw is optional and never a field in an attachment or transcript.
use super::*;
use nsh_core::element::{ElementRef, ImageSrc};

#[derive(Clone, PartialEq)]
pub(super) struct Region {
    pub target: Target,
    pub size: [f32; 2],
    pub edges: [f32; 4],
}

pub(super) fn unchanged(store: Store, snapshot: &Picker) -> bool {
    let (Some(parent), Some(region)) = (snapshot.choices.get(1), snapshot.region.as_ref()) else {
        return false;
    };
    store
        .desktop
        .point
        .with_untracked(|p| p.as_ref() == Some(snapshot))
        && Recipient::current(store).as_ref() == Some(&snapshot.recipient)
        && store.desktop.board.with_untracked(|board| {
            parent
                .tile
                .and_then(|id| board.tile(id))
                .is_some_and(|t| t.target == region.target)
        })
        && visible_choices(store)
            .iter()
            .any(|c| c.tile == parent.tile && c.span == parent.span && c.title == parent.title)
}

pub(super) fn control(
    store: Store,
    owner: ElementRef,
    snapshot: &Picker,
    selected: Signal<usize>,
) -> View {
    let Some(Region { size, edges, .. }) = snapshot.region else {
        return view();
    };
    let [l, t, r, b] = edges;
    if l >= r || t >= b {
        return view();
    }
    let copy = snapshot.clone();
    let scale = (460. / (r - l)).min(104. / (b - t)).min(2.);
    view().child(when(
        move || selected.get() == 0,
        move || {
            let copy = copy.clone();
            let busy = signal(false);
            let local = signal(None::<(std::sync::Arc<str>, String)>);
            let frame = copy.clone();
            effect(move || {
                // Subscribe to the same board and scroll position used for capture.
                if local.with(Option::is_some) && !unchanged(store, &frame) {
                    local.set(None);
                }
            });
            let button = button(
                move || {
                    if local.with(Option::is_some) {
                        "Hide preview"
                    } else {
                        "Preview locally"
                    }
                },
                Tone::Quiet,
                move || {
                    if busy.get_untracked() {
                        return;
                    }
                    if local.get_untracked().is_some() {
                        local.set(None);
                        return;
                    }
                    if !unchanged(store, &copy) {
                        store
                            .toast
                            .set(Some(("Layout changed. Select again.".into(), false)));
                        return;
                    }
                    let expected = copy.clone();
                    let request = capture::crop(owner, size, edges);
                    busy.set(true);
                    drop(spawn(async move {
                        let frame = request.await;
                        if busy.try_get() != Some(true) {
                            return;
                        }
                        busy.set(false);
                        if !unchanged(store, &expected) || selected.get_untracked() != 0 {
                            return;
                        }
                        if let Some(uri) = frame
                            .as_deref()
                            .and_then(crate::browser::encode_png_data_uri)
                        {
                            let time = chrono::Local::now().format("%H:%M:%S").to_string();
                            local.set(Some((uri, time)));
                        } else {
                            store.toast.set(Some((
                                "Local preview unavailable. Only the text below can be attached."
                                    .into(),
                                false,
                            )));
                        }
                    }));
                },
            );
            column()
                .gap(px(3.))
                .child(
                    row()
                        .items_center()
                        .gap(px(6.))
                        .child(button)
                        .child(small(move || {
                            local.with(|frame| match frame {
                                Some((_, time)) => {
                                    format!("Redrawn at {time} · static · never attached")
                                }
                                None => "May omit layers · never attached".to_string(),
                            })
                        })),
                )
                .child(when(
                    move || local.with(Option::is_some),
                    move || {
                        let Some((uri, _)) = local.get_untracked() else {
                            return view();
                        };
                        view()
                            .w(px((r - l) * scale))
                            .h(px((b - t) * scale))
                            .accessibility_elements_hidden(true)
                            .child(image(ImageSrc::from(uri.to_string())).w_full().h_full())
                    },
                ))
        },
    ))
}

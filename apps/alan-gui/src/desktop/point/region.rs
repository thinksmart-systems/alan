//! The board and this input surface are siblings. Only the latter receives
//! touches while aiming. It owns no control identifiers or dispatch handles.
use super::*;
use nsh_core::{TouchEvent, TouchPhase};

type Position = [f32; 2];

#[derive(Clone, Copy, PartialEq)]
struct Area {
    start: Position,
    end: Position,
}

impl Area {
    fn bounds(self) -> [f32; 4] {
        let [x, y] = self.start;
        let [a, b] = self.end;
        [x.min(a), y.min(b), x.max(a), y.max(b)]
    }

    fn parse(value: &str) -> Option<Self> {
        let mut numbers = value.split(',').map(|part| part.trim().parse::<f32>().ok());
        let start = [numbers.next()??, numbers.next()??];
        let end = match numbers.next() {
            None => start,
            Some(a) => [a?, numbers.next()??],
        };
        (numbers.next().is_none()
            && start
                .into_iter()
                .chain(end)
                .all(|n| (0.0..=1_000_000.).contains(&n)))
        .then_some(Self { start, end })
    }
}

pub(super) fn begin(store: Store) {
    let signal = store.desktop.point;
    let Some(mut picker) = signal.get_untracked() else {
        return;
    };
    picker.choices = visible_choices(store);
    if picker.choices.is_empty() || Recipient::current(store).as_ref() != Some(&picker.recipient) {
        signal.set(None);
        store.toast.set(Some((
            "Return to your chat and select the area again.".into(),
            false,
        )));
        return;
    }
    #[cfg(target_os = "macos")]
    {
        picker.region = None;
    }
    picker.pointing = true;
    signal.set(Some(picker));
}

fn locate(
    choices: &[Choice],
    [width, height]: Position,
    inset: f32,
    area: Area,
) -> Option<Vec<Choice>> {
    if !area.start.into_iter().chain(area.end).all(f32::is_finite) {
        return None;
    }
    let [l, t, r, b] = area.bounds();
    if !(inset <= t && b < height - inset && 0. <= l && r < width) {
        return None;
    }
    let parent = choices.iter().find(|choice| {
        choice.span.as_ref().is_some_and(|(s, w)| {
            (width - w).abs() <= 0.5 && s.offset(l).is_some() && s.offset(r).is_some()
        })
    })?;
    let Some(tile) = parent.tile else {
        return Some(vec![parent.clone()]);
    };
    let (span, _) = parent.span.as_ref()?;
    let left = l - span.full.start;
    let top = t - inset;
    let label = format!(
        "Tile {tile} · ({left:.0}, {top:.0}) · {:.0} × {:.0} pt",
        r - l,
        b - t
    );
    let data = json!({
        "surface":"desktop/region", "tile":tile,
        "captured":chrono::Utc::now().to_rfc3339(),
        "gui":env!("CARGO_PKG_VERSION"),"commit":option_env!("ALAN_BUILD_COMMIT"),
        "tile_bounds_pt":[span.full.end - span.full.start,height-2.*inset],
        "from_top_left_pt":[left,top,r-span.full.start,b-inset],
        "container":parent.title,
        "source":"apps/alan-gui/src/desktop/surface.rs#tile",
        "coverage":"Visible geometry only. No pixels, control identity or action. Never resolve a local number against later work."
    });
    Some(vec![
        Choice {
            tile: Some(tile),
            span: None,
            title: label,
            payload: format!("Frozen region (data only, no authority)\n{data}"),
        },
        parent.clone(),
    ])
}

fn confirm(store: Store, size: Position, area: Area) {
    let d = store.desktop;
    let Some(mut p) = d.point.get_untracked().filter(|p| p.pointing) else {
        return;
    };
    let current = visible_choices(store);
    if Recipient::current(store).as_ref() != Some(&p.recipient)
        || !p
            .choices
            .iter()
            .map(|c| (&c.span, c.tile, &c.title))
            .eq(current.iter().map(|c| (&c.span, c.tile, &c.title)))
    {
        d.point.set(None);
        store.toast.set(Some((
            "Layout or recipient changed. Select again.".into(),
            false,
        )));
        return;
    }
    let inset = d.board.with_untracked(Board::gap);
    let Some(frozen) = locate(&current, size, inset, area) else {
        store.toast.set(Some((
            "Choose a point or rectangle inside one visible tile or gap.".into(),
            false,
        )));
        return;
    };
    #[cfg(target_os = "macos")]
    {
        p.region = frozen.get(1).and_then(|parent| {
            let tile = parent.tile?;
            d.board.with_untracked(|b| {
                b.tile(tile).map(|item| preview::Region {
                    size,
                    edges: area.bounds(),
                    target: item.target.clone(),
                })
            })
        });
    }
    p.choices = frozen;
    p.pointing = false;
    d.point.set(Some(p));
}

pub(in crate::desktop) fn desktop(store: Store, workspace: View, dock: View) -> View {
    let owner = element_ref();
    column()
        .flex_1()
        .min_w(px(0.))
        .gap(px(0.))
        .relative()
        .bg(move || store.desktop.frame())
        .child(shield(store, workspace.element_ref(&owner)))
        .child(shield(store, dock))
        .child(layer(store))
        .child(super::panel_for(store, owner))
}

fn layer(store: Store) -> impl IntoElement {
    let picker = store.desktop.point;
    nsh_core::element::desktop::current_window().on_focus_change(move |focused| {
        if !focused && picker.with_untracked(|p| p.as_ref().is_some_and(|p| p.pointing)) {
            picker.set(None);
        }
    });
    when(
        move || picker.with(|p| p.as_ref().is_some_and(|p| p.pointing)),
        move || {
            let size = signal([0., 0.]);
            let preview = signal(None::<Area>);
            let drag = stored(None::<(u32, Position)>);
            let finish = move |area: Area| confirm(store, size.get_untracked(), area);
            let surface = view()
                .relative()
                .flex_1()
                .min_h(px(0.))
                .mx(px(6.))
                .overflow_hidden()
                .bg(ink::accent_wash)
                .cursor(Cursor::Crosshair)
                .pointer_events(PointerEvents::BoxOnly)
                .on_layout(move |b: &Bounds<Points>| {
                    let next = [b.size.width.0, b.size.height.0];
                    let previous = size.get_untracked();
                    if previous != next {
                        if previous != [0., 0.]
                            && picker.with_untracked(|p| p.as_ref().is_some_and(|p| p.pointing))
                        {
                            picker.set(None);
                            store
                                .toast
                                .set(Some(("Desktop resized. Select again.".into(), false)));
                        }
                        size.set(next);
                        drag.replace(None);
                        preview.set(None);
                    }
                })
                .on_mouse_move(move |e: &nsh_core::MouseEvent| {
                    if e.pressed_button.is_none() {
                        let p = [e.position.x.0, e.position.y.0];
                        preview.set(Some(Area { start: p, end: p }));
                    }
                })
                .on_touch(move |event: &TouchEvent| {
                    let [p] = event.points.as_slice() else {
                        drag.replace(None);
                        preview.set(None);
                        return;
                    };
                    let end = [p.location.x.0, p.location.y.0];
                    match event.phase {
                        TouchPhase::Start => {
                            drag.replace(Some((p.id, end)));
                            preview.set(Some(Area { start: end, end }));
                        }
                        TouchPhase::Move => {
                            if let Some((id, start)) = drag.get()
                                && id == p.id
                            {
                                preview.set(Some(Area { start, end }));
                            }
                        }
                        TouchPhase::End => {
                            if let Some((id, start)) = drag.replace(None)
                                && id == p.id
                            {
                                finish(Area { start, end });
                            }
                        }
                        TouchPhase::Cancel => {
                            drag.replace(None);
                            preview.set(None);
                        }
                    }
                })
                .child(when(
                    move || preview.with(Option::is_some),
                    move || {
                        let edge = move || preview.get().map(Area::bounds).unwrap_or_default();
                        view()
                            .absolute()
                            .pointer_events(PointerEvents::None)
                            .left(move || px(edge()[0] - 1.))
                            .top(move || px(edge()[1] - 1.))
                            .w(move || px((edge()[2] - edge()[0] + 2.).max(5.)))
                            .h(move || px((edge()[3] - edge()[1] + 2.).max(5.)))
                            .border(px(2.))
                            .border_color(ink::accent)
                            .bg(ink::accent_wash)
                    },
                ));
            let keys = input()
                .auto_focus(true)
                .flex_1()
                .placeholder("Click a point, drag a box, or enter x,y or x,y,x,y")
                .accessible(true)
                .label("Choose coordinates from the top left of the desktop")
                .on_key_press(move |key: &str| {
                    if key == "Escape" {
                        picker.set(None)
                    }
                })
                .on_change(move |v: &str| preview.set(Area::parse(v)))
                .on_submit(move |v: &str| {
                    if let Some(area) = Area::parse(v) {
                        finish(area)
                    }
                });
            column()
                .gap(px(0.))
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .w_full()
                .h_full()
                .child(surface)
                .child(
                    row()
                        .h(px(40.))
                        .flex_shrink_0()
                        .bg(ink::card)
                        .items_center()
                        .gap(px(8.))
                        .child(keys)
                        .child(caption(move || {
                            if let Some(area) = preview.get() {
                                let [x, y, r, b] = area.bounds();
                                format!("{x:.1}, {y:.1} · {:.1} × {:.1} pt", r - x, b - y)
                            } else {
                                format!("{:.0} × {:.0} pt", size.get()[0], size.get()[1])
                            }
                        }))
                        .child(button("Cancel", Tone::Plain, move || picker.set(None))),
                )
        },
    )
}

#[cfg(test)]
mod tests;

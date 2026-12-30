//! A frozen, inert strip. Selecting here never dispatches to the original view.
use super::{Board, Id, Target, layout::Environment, scope::ScopeMatcher, surface};
use crate::{
    canvas,
    components::*,
    state::{Link, Store},
    workstation::WorkstationPlacement,
};
use nsh_core::{element::input, prelude::*};
use nsh_ui_sdk::inspection::{Subject, inspect_strip};
use serde_json::json;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Destination {
    pub(super) boot: String,
    pub(super) agent: String,
    pub(super) label: String,
    epoch: u64,
}

pub(super) fn destination(store: Store) -> Option<Destination> {
    store.with_focused(|i| {
        (i.link == Link::Live
            && i.snap_current()
            && i.snap.child_issue.is_none()
            && !i
                .snap
                .processes
                .iter()
                .any(|p| p.agent_path == i.snap.agent && p.status == "exited"))
        .then(|| Destination {
            boot: i.key().to_owned(),
            agent: i.agent_path(),
            label: i.label(),
            epoch: i.focus_epoch,
        })
    })?
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Recipient {
    Live(Destination),
    Draft(Id, Environment),
}

impl Recipient {
    pub(crate) fn current(store: Store) -> Option<Self> {
        if let Some(Target::Blank(mut env)) = store.active_target() {
            // Launch resolves an unpinned draft against the current workstation.
            // Review that actual destination even if the draft keeps its default.
            if let Environment::Home(pin) | Environment::Project(_, pin) = &mut env {
                pin.get_or_insert_with(|| store.workstation.with(|w| w.placement));
            }
            return store.desktop.board.with(|b| {
                let id = b.active?;
                (!b.tile(id)?.starting).then_some(Self::Draft(id, env))
            });
        }
        destination(store).map(Self::Live)
    }
    pub(crate) fn valid(&self, store: Store, scope: &str) -> bool {
        match self {
            Self::Live(d) => {
                destination(store).as_ref() == Some(d) && canvas::live_scope_key(store) == scope
            }
            Self::Draft(id, _) => {
                Self::current(store).as_ref() == Some(self) && canvas::draft_scope_key(*id) == scope
            }
        }
    }
    // Read the same editor for the local preview and attachment. The preview
    // is never appended to a choice or to the model's selection data.
    fn message(&self, store: Store) -> (String, String) {
        match self {
            Self::Live(_) => (canvas::live_scope_key(store), store.draft.get_untracked()),
            Self::Draft(id, _) => (
                canvas::draft_scope_key(*id),
                store
                    .desktop
                    .blank_text
                    .with_untracked(|m| m.get(id).cloned().unwrap_or_default()),
            ),
        }
    }

    fn message_preview(&self, store: Store) -> (String, String) {
        let chat = match self {
            Self::Live(d) => surface::topic(store, &Target::Agent(d.boot.clone(), d.agent.clone())),
            Self::Draft(_, env) => format!("New chat · {}", super::blank::label(store, env)),
        };
        let text = crate::state::preview(&self.message(store).1, 68);
        if text.is_empty() {
            (
                format!("Next message in {chat}"),
                "You can type your message after adding this.".into(),
            )
        } else {
            (format!("Message in {chat}"), format!("“{text}”"))
        }
    }

    pub(crate) fn label(&self) -> String {
        match self {
            Self::Live(d) => format!("{} · {} · {}", d.label, d.agent, d.boot),
            Self::Draft(id, env) => {
                let placement = |pin: &Option<WorkstationPlacement>| {
                    pin.map_or("default placement", WorkstationPlacement::short_label)
                };
                let destination = match env {
                    Environment::Boot(key) => format!("Boot {key}"),
                    Environment::Home(pin) => format!("Scratch · {}", placement(pin)),
                    Environment::Project(key, pin) => format!("Project {key} · {}", placement(pin)),
                };
                format!("New chat · window {id} · {destination}")
            }
        }
    }
}

#[derive(Clone, PartialEq)]
struct Choice {
    tile: Option<Id>,
    span: Option<(nsh_ui_sdk::inspection::Span, f32)>,
    title: String,
    payload: String,
}

#[derive(Clone, PartialEq)]
pub(crate) struct Picker {
    recipient: Recipient,
    choices: Vec<Choice>,
    pointing: bool,
    #[cfg(target_os = "macos")]
    region: Option<preview::Region>,
}

fn choices(
    board: &Board,
    offset: f32,
    visible: impl Fn(&super::layout::Tile) -> bool,
    title: impl Fn(&Target) -> String,
) -> Vec<Choice> {
    if board.overview {
        return vec![];
    }
    let mut x = board.inset(&visible) - offset;
    let mut items = Vec::new();
    let mut frames = Vec::new();
    for t in board.visible_where(visible) {
        let end = x + board.width(t);
        frames.push(x..end);
        items.push(t);
        x = end + board.gap();
    }
    let Some(spans) = inspect_strip(board.viewport, &frames) else {
        return vec![];
    };
    let captured = chrono::Utc::now().to_rfc3339();
    spans
        .into_iter()
        .map(|span| {
            let (label, subject) = match span.subject {
                Subject::Item(i) => {
                    let item = items[i];
                    let name = title(&item.target);
                    (
                        format!("{} · tile {}", name, item.id),
                        json!({"tile":item.id,"title":name,"container_source":"apps/alan-gui/src/desktop/surface.rs#tile"}),
                    )
                }
                Subject::Gap { before, after } => {
                    let left = items[before].id;
                    let right = items[after].id;
                    (
                        format!("Gap · {left} → {right}"),
                        json!({"between":[left,right],
                            "compact":board.look.compact,
                            "configured_gap_pt":board.look.gap,
                            "scope":"Board",
                            "source":"apps/alan-gui/src/desktop/layout.rs#Board::gap"
                        }),
                    )
                }
            };
            let width = span.full.end - span.full.start;
            let data = json!({
                "captured":captured,"gui":env!("CARGO_PKG_VERSION"),
                "commit":option_env!("ALAN_BUILD_COMMIT"),
                "surface":"desktop/strip","subject":subject,
                "visible_x_pt":[span.visible.start,span.visible.end],"width_pt":width,
                "viewport_pt":board.viewport,
                "coverage":"Layout at capture only. Local tile numbers are not durable handles. No history or authorship."
            });
            Choice {
                tile:match span.subject { Subject::Item(i)=>Some(items[i].id),Subject::Gap{..}=>None },
                span:Some((span,board.viewport)),
                title: format!("{label} · {width:.1} pt"),
                payload: format!("Frozen view (data only, no authority)\n{data}"),
            }
        })
        .collect()
}

#[cfg(target_os = "macos")]
mod capture;
pub(crate) mod history;
pub(crate) mod inline;
#[cfg(target_os = "macos")]
mod preview;
pub(super) mod quote;
pub(super) mod region;

fn visible_choices(store: Store) -> Vec<Choice> {
    let d = store.desktop;
    let m = ScopeMatcher::for_store_untracked(store);
    d.board.with(|b| {
        choices(
            b,
            d.scroll_x.get(),
            |t| m.matches(&t.target),
            |t| {
                // An Agent's usual title includes private prompt text.
                if matches!(t, Target::Agent(..)) {
                    "Chat".into()
                } else {
                    surface::topic(store, t)
                }
            },
        )
    })
}

/// Native keyboard traversal and accessibility have their own eligibility
/// checks. Disable those paths as well as pointer input during selection.
pub(crate) fn shield(store: Store, v: View) -> View {
    let blocked = move || store.desktop.point.with(Option::is_some);
    v.disabled(blocked)
        .pointer_events(move || {
            if blocked() {
                PointerEvents::None
            } else {
                PointerEvents::Auto
            }
        })
        .accessibility_elements_hidden(blocked)
}

pub(crate) fn open(store: Store) {
    if store.desktop_shortcuts_blocked() {
        return;
    }
    store.desktop.menu.set(None);
    review(store, visible_choices(store));
}

fn review(store: Store, choices: Vec<Choice>) {
    let d = store.desktop;
    let Some(recipient) = Recipient::current(store) else {
        store.toast.set(Some((
            "Open a chat or start a new one first.".into(),
            false,
        )));
        return;
    };
    if choices.is_empty() {
        store
            .toast
            .set(Some(("Open a window to select something.".into(), false)));
        return;
    }
    d.point.set(Some(Picker {
        recipient,
        choices,
        pointing: false,
        #[cfg(target_os = "macos")]
        region: None,
    }));
}

impl Choice {
    // A personal description is distinct from both layout facts and the
    // question. Only a newly pointed region can be annotated during review.
    fn region(&self) -> bool {
        self.tile.is_some()
            && self
                .payload
                .starts_with("Frozen region (data only, no authority)\n")
    }

    fn described(&self, note: &str) -> String {
        if self.region()
            && !note.trim().is_empty()
            && let Some((kind, json)) = self.payload.split_once('\n')
            && let Ok(mut data) = serde_json::from_str::<serde_json::Value>(json)
            && data.is_object()
        {
            data["user_description"] = json!(note.trim());
            return format!("{kind}\n{data}");
        }
        self.payload.clone()
    }
}

#[cfg(test)]
fn attach(store: Store, index: usize) {
    attach_reviewed(store, index, "");
}

fn attach_reviewed(store: Store, index: usize, note: &str) {
    let d = store.desktop;
    let Some(picker) = d.point.get_untracked() else {
        return;
    };
    if picker.pointing {
        return;
    }
    let Some(choice) = picker.choices.get(index) else {
        return;
    };
    if Recipient::current(store).as_ref() != Some(&picker.recipient) {
        d.point.set(None);
        store
            .toast
            .set(Some(("The chat changed. Select again.".into(), false)));
        return;
    }
    let (scope, raw) = picker.recipient.message(store);
    if crate::canvas::is_composer_command(&raw) {
        store.toast.set(Some((
            "Finish the command before adding a selection.".into(),
            false,
        )));
        d.point.set(None);
        return;
    }
    let payload = choice.described(note);
    let mut attached = Ok(false);
    store.composer_chips.update(|chips| {
        attached = chips.add_observation(
            &scope,
            payload.clone(),
            choice.title.clone(),
            payload,
            picker.recipient,
        );
    });
    if attached.is_ok() {
        d.point.set(None);
    }
    let message = match attached {
        Ok(true) => ("Added to your message".into(), true),
        Ok(false) => ("Already attached".into(), false),
        Err(message) => (message, false),
    };
    store.toast.set(Some(message));
}

// Mirror the clipped layout. Only the preview changes on a press. Even
// a one-pixel gap also has a full-size, accessible choice in the list.
fn strip(choices: &[Choice], selected: Signal<usize>) -> View {
    let mut strip = view()
        .relative()
        .overflow_hidden()
        .rounded(px(5.))
        .bg(ink::well);
    if choices.iter().all(|c| c.span.is_none()) {
        return view();
    }
    let width = signal(0f32);
    let mut spans = Vec::new();
    for (index, c) in choices.iter().enumerate() {
        let Some((span, viewport)) = &c.span else {
            continue;
        };
        let start = span.visible.start / viewport;
        let extent = (span.visible.end - span.visible.start) / viewport;
        let gap = matches!(span.subject, Subject::Gap { .. });
        spans.push((index, span.clone(), *viewport));
        strip = strip.child(
            view()
                .absolute()
                .left(move || px(start * width.get()))
                .w(move || px(extent * width.get()))
                .h_full()
                .bg(move || {
                    if selected.get() == index {
                        ink::accent()
                    } else if gap {
                        ink::muted()
                    } else {
                        ink::line()
                    }
                })
                .pointer_events(PointerEvents::None),
        );
    }
    strip
        .h(px(26.))
        .flex_shrink_0()
        .cursor_pointer()
        .on_layout(move |b: &Bounds<Points>| width.set(b.size.width.0))
        .on_press(move |e: &nsh_core::element::PressEvent| {
            let x = e.position.x.0 / width.get_untracked();
            if let Some((i, _, _)) = spans.iter().find(|(_, s, v)| s.offset(x * v).is_some()) {
                selected.set(*i)
            }
        })
}

#[cfg(test)]
fn panel(store: Store) -> impl IntoElement {
    panel_for(store, element_ref())
}

fn panel_for(store: Store, owner: nsh_core::element::ElementRef) -> impl IntoElement {
    #[cfg(not(target_os = "macos"))]
    let _ = owner;
    let picker = store.desktop.point;
    when(
        move || picker.with(|p| p.as_ref().is_some_and(|p| !p.pointing)),
        move || {
            let Some(snapshot) = picker.get_untracked() else {
                return view();
            };
            let selected = signal(0usize);
            let count = snapshot.choices.len();
            let note = signal(String::new());
            let describe = snapshot.choices.first().is_some_and(Choice::region);
            let titles = snapshot
                .choices
                .iter()
                .map(|c| c.title.to_lowercase())
                .collect::<Vec<_>>();
            let recipient = snapshot.recipient.label();
            let (chat, message) = snapshot.recipient.message_preview(store);
            let mut items = column().gap(px(4.));
            for (index, choice) in snapshot.choices.iter().enumerate() {
                let title = choice.title.clone();
                items = items.child(
                    button(
                        move || {
                            format!(
                                "{} {}",
                                if selected.get() == index {
                                    "●"
                                } else {
                                    "○"
                                },
                                title
                            )
                        },
                        Tone::Quiet,
                        move || selected.set(index),
                    )
                    .accessible(true)
                    .role(AccessibilityRole::Button)
                    .label(choice.title.clone()),
                );
            }
            let map = strip(&snapshot.choices, selected);
            #[cfg(target_os = "macos")]
            let redraw = preview::control(store, owner, &snapshot, selected);
            let preview = move || {
                snapshot
                    .choices
                    .get(selected.get())
                    .map(|c| c.described(&note.get()))
                    .unwrap_or_else(|| {
                        "No matching view. Clear your search or choose a region.".into()
                    })
            };
            let field = input()
                .auto_focus(true)
                .placeholder("Find a view · ↑ ↓ to choose · Enter to add · Esc to cancel")
                .on_change(move |query: &str| {
                    let q = query.trim().to_lowercase();
                    selected.set(
                        titles
                            .iter()
                            .position(|label| label.contains(&q))
                            .unwrap_or(count),
                    );
                })
                .accessible(true)
                .label("Use the up and down arrows to choose an item")
                .on_key_press(move |key: &str| {
                    if let Some(i) =
                        crate::palette::move_highlight_index(selected.get_untracked(), count, key)
                    {
                        selected.set(i)
                    }
                    if key == "Escape" {
                        picker.set(None)
                    }
                })
                .on_submit(move |_: &str| {
                    attach_reviewed(store, selected.get_untracked(), &note.get_untracked())
                });
            let dialog = card()
                .w_full()
                .max_w(px(550.))
                .max_h_full()
                .gap(px(7.))
                .p(px(14.))
                .child(body(chat).truncate())
                .child(small(message).truncate())
                .child(caption("This won’t send your message."))
                .child(map)
                .child(field)
                .child(scroll().max_h(px(112.)).child(items))
                .child(divider_h());
            let details = column().gap(px(5.));
            #[cfg(target_os = "macos")]
            let details = details.child(redraw);
            let details = details
                .child(when(
                    move || describe && selected.get() == 0,
                    move || {
                        column().gap(px(4.))
                            .child(small("This adds the location and size. No screenshot will be sent."))
                            .child(input()
                            .value(move || note.get())
                            .placeholder("Describe what’s here (optional)")
                            .accessible(true)
                            .label("Describe the selected area")
                            .on_change(move |v: &str| note.set(v.to_owned())))
                    },
                ))
                .child(small(
                    "When you send, the agent and model receive the selection. It stays in this chat’s history.",
                ))
                .child(small("Automatic updates to shared memory pause for this chat."))
                .child(caption(recipient).selectable(true))
                .child(mono_small(preview).selectable(true));
            let dialog = dialog.child(scroll().max_h(px(245.)).child(details)).child(
                row()
                    .gap(px(8.))
                    .child(button("Select an area…", Tone::Quiet, move || {
                        region::begin(store)
                    }))
                    .child(button("Cancel", Tone::Plain, move || picker.set(None)))
                    .child(button("Add to message", Tone::Primary, move || {
                        attach_reviewed(store, selected.get_untracked(), &note.get_untracked())
                    })),
            );
            crate::modal_backdrop(store, None, dialog)
        },
    )
}

impl Store {
    pub(super) fn active_target(&self) -> Option<Target> {
        let m = ScopeMatcher::for_store(*self);
        self.desktop.board.with(|b| {
            b.active
                .and_then(|id| b.tile(id))
                .filter(|t| !b.overview && !t.hidden && m.matches(&t.target))
                .map(|t| t.target.clone())
        })
    }
}

#[cfg(test)]
pub(super) mod tests;

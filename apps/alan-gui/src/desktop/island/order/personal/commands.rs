//! Saved commands reuse bindings and the same evidence projection. Listing one
//! never runs user code. Only an explicit selection takes a snapshot.
use super::*;
use crate::palette::{Command, Item};

pub(super) fn catalog(lib: &Library) -> impl Iterator<Item = (&str, &str, Option<&str>)> {
    lib.commands()
        .chain(builtins::ALL.iter().map(|c| (c.site, c.name, None)))
}

pub(crate) fn method_items(store: Store, out: &mut Vec<Item>) {
    store.desktop.monitor_rules.with(|book| {
        for (site, name, project) in catalog(&book.rules.library) {
            out.push(Item {
                label: name.into(),
                hint: if site.starts_with("input/") {
                    "Pinned · enter input".into()
                } else if builtins::command(site).is_some() {
                    "Built in".into()
                } else {
                    project.unwrap_or("All projects").into()
                },
                command: Command::InvokeDefinition(site.into(), book.rules.generation),
            });
        }
    })
}

pub(crate) fn run_method(store: Store, site: &str, generation: u64) {
    if !store.desktop.monitor_rules.with_untracked(|book| {
        book.rules.generation == generation && scope(&book.rules.library, site).is_some()
    }) {
        store
            .toast
            .set(Some(("Command changed. Reopen Quick Open.".into(), false)));
        return;
    }
    store.desktop.method_from.set(Some(Origin {
        site: site.into(),
        query: String::new(),
    }));
    crate::palette::run(store, &Command::EditDefinition)
}

pub(super) fn scope<'a>(lib: &'a Library, site: &str) -> Option<Option<&'a str>> {
    catalog(lib).find(|c| c.0 == site).map(|c| c.2)
}

pub(super) fn rows(store: Store, lib: &Library, site: &str) -> Option<Vec<Sample>> {
    let project = scope(lib, site)?;
    let entries = modify::scoped_baseline(store, project);
    if builtins::command(site).is_some() {
        builtins::inputs(&entries)
    } else {
        samples(&entries)
    }
}

pub(super) fn inputs(rows: &[Sample]) -> String {
    rows.iter()
        .enumerate()
        .map(|(i, r)| format!("{} · {}", i + 1, r.value))
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn result(store: Store, from: Origin, base: std::rc::Rc<Book>) -> View {
    let lib = &base.rules.library;
    let Some(p) = builtins::resolve(lib, &from.site) else {
        return view().child(caption("Command unavailable"));
    };
    if let Some(label) = from.site.strip_prefix("input/") {
        return live::reuse(store, base, label.to_owned(), from.site.clone(), p);
    }
    let scope = scope(lib, &from.site).flatten().unwrap_or("All projects");
    let edit_mode = signal(false);
    let label = format!("{} · {scope}", p.run);
    let result = match untracked(|| evaluate(lib, &from.site, rows(store, lib, &from.site))) {
        Some(Ok((rows, output))) => format!(
            "{}\n\n{} items\n{}",
            describe(&output),
            rows.len(),
            inputs(&rows)
        ),
        Some(Err(e)) => format!("Result unavailable · {e}"),
        None => "Command unavailable".to_owned(),
    };
    view().child(dynamic(move || {
        if edit_mode.get() {
            return edit(store, base.clone(), Some(from.clone()));
        }
        column()
            .p(px(16.))
            .gap(px(9.))
            .child(
                row()
                    .child(small(label.clone()))
                    .child(view().flex_1())
                    .child(button_sized("Close", Tone::Plain, BtnSize::Xs, move || {
                        store.close_palette()
                    })),
            )
            .child(caption("Snapshot at run time. Run again to refresh."))
            .child(
                scroll()
                    .max_h(px(320.))
                    .child(mono_small(result.clone()).selectable(true)),
            )
            .child(button_sized(
                "Edit command…",
                Tone::Plain,
                BtnSize::Sm,
                move || edit_mode.set(true),
            ))
    }))
}

fn focused_project(store: Store) -> Option<String> {
    store
        .with_focused(|i| {
            i.snap
                .project_root
                .as_ref()
                .map(|root| root.project_key.clone())
        })
        .flatten()
        .filter(|key| !key.is_empty())
}

pub(super) fn controls(
    store: Store,
    base: std::rc::Rc<Book>,
    source: Signal<String>,
    built: Signal<Option<(String, Program)>>,
    review: Signal<Option<Review>>,
    message: Signal<String>,
    origin: Option<&Origin>,
) -> View {
    let mut bar = row().gap(px(6.));
    let slot = origin.and_then(|from| builtins::command(&from.site));
    let project = untracked(|| focused_project(store)).filter(|_| slot.is_none());
    let query = origin.map(|o| o.query.as_str()).unwrap_or_default();
    for target in std::iter::once(None).chain(project.map(Some)) {
        let query = query.to_owned();
        let base = base.clone();
        let label = match target.as_deref() {
            None => "Try command · all projects".to_owned(),
            Some(key) => format!("Try command · {key}"),
        };
        bar = bar.child(button_sized(label, Tone::Plain, BtnSize::Xs, move || {
            let trial = || {
                if target.is_some() && target != focused_project(store) {
                    return Err("Project changed. Reopen Quick Open.");
                }
                let mut p = candidate(source, built)?;
                builtins::imports(&base.rules.library, &mut p, false);
                let mut lib = base.rules.library.clone();
                let site = if let Some(cmd) = slot.filter(|cmd| p.run == cmd.name) {
                    lib.bind(cmd.site, p, false)?;
                    cmd.site.to_owned()
                } else {
                    lib.command(p, target.clone())?
                };
                if lib == base.rules.library {
                    return Err("Already saved in Quick Open");
                }
                compare(store, (*base).clone(), lib, &query, &site)
            };
            preview(untracked(trial), review, message)
        }));
    }
    if let Some(origin) = origin.filter(|f| {
        scope(&base.rules.library, &f.site).is_some()
            && base.rules.library.resolve(&f.site).is_some()
    }) {
        let site = origin.site.clone();
        bar = bar.child(button_sized(
            if slot.is_some() {
                "Restore default"
            } else {
                "Remove command"
            },
            Tone::Plain,
            BtnSize::Xs,
            move || {
                let mut lib = base.rules.library.clone();
                lib.detach(&site);
                if !save(store, &base, Some(lib)) {
                    message.set("Reopen to check local changes".into());
                }
            },
        ));
    }
    bar
}

// Ordinary edits touch only function source. Keep the complete document
// visible first for an incoming proposal, including its other definitions.
pub(super) fn function(text: &str) -> Option<(serde_json::Value, String, &'static str)> {
    if text.len() > LIMIT {
        return None;
    }
    let doc: serde_json::Value = serde_json::from_str(text).ok()?;
    let name = doc["run"].as_str()?.to_owned();
    let body = &doc["definitions"][&name]["body"];
    let key = ["typescript", "rust_fn"]
        .into_iter()
        .find(|k| body[*k].is_string())?;
    Some((doc, name, key))
}

pub(super) fn function_editor(
    source: Signal<String>,
    review: Signal<Option<Review>>,
    message: Signal<String>,
    incoming: bool,
) -> View {
    let full = signal(incoming);
    let current = computed(move || function(&source.get()).map(|(_, name, key)| (name, key)));
    view().child(dynamic(move || {
        let mut content = column().gap(px(5.));
        let simple = if let Some((name, key)) = current.get() {
            let whole = full.get();
            content = content.child(
                row()
                    .items_center()
                    .child(caption(format!(
                        "{} · {name}",
                        if key == "typescript" {
                            "TypeScript"
                        } else {
                            "Rust"
                        }
                    )))
                    .child(view().flex_1())
                    .child(button_sized(
                        if whole {
                            "Edit function"
                        } else {
                            "Source & examples"
                        },
                        Tone::Plain,
                        BtnSize::Xs,
                        move || full.set(!whole),
                    )),
            );
            !whole
        } else {
            false
        };
        content.child(
            input()
                .w_full()
                .multiline(true)
                .h(px(92.))
                .text_size(px(ts::SMALL))
                .value(move || {
                    let text = source.get();
                    if simple && let Some((doc, name, key)) = function(&text) {
                        return doc["definitions"][&name]["body"][key]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned();
                    }
                    text
                })
                .on_change(move |v: &str| {
                    let next = if simple {
                        let Some((mut doc, name, key)) = function(&source.get_untracked()) else {
                            return;
                        };
                        doc["definitions"][&name]["body"][key] = json!(v);
                        doc.to_string()
                    } else {
                        v.to_owned()
                    };
                    source.set(next);
                    review.set(None);
                    message.set(String::new());
                }),
        )
    }))
}

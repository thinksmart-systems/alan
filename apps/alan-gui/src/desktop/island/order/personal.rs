//! The owner projects evidence. Methods see values, never navigation or access.
use super::*;
use crate::method::{
    program::{LIMIT, Program},
    uses::{Library, Output, Sample, project},
};
use nsh_core::element::input;
use serde_json::json;
pub(crate) mod builtins;
pub(crate) mod commands;
mod compile;
mod live;
mod request;
pub(crate) use request::{Request, review_action, review_evaluation};
pub(super) const MONITOR: &str = "Monitor";
pub(super) const SEARCH: &str = "Quick Open";
type Evaluation = Option<Result<(Vec<Sample>, Output), &'static str>>;

pub(super) fn sample(row: &AgentEntry, class: bool) -> Option<Sample> {
    let fact = Fact::capture(row)?;
    let mut value = json!({"unknown":fact.unknown,"state":row.state.label()});
    if row.evidence.complete {
        value["pending"] = json!(row.pending_requests);
    }
    if let Some((_, project, _)) = &row.stream {
        value["project"] = json!(project);
    }
    Some(Sample {
        class,
        value,
        witness: json!([row.instance_key, row.agent_path, fact.revision]).to_string(),
    })
}

fn samples(rows: &[AgentEntry]) -> Option<Vec<Sample>> {
    if rows.is_empty() || rows.len() > modify::LIMIT {
        return None;
    }
    rows.iter().map(|row| sample(row, false)).collect()
}

// In a view a predicate controls ordering. A command returns its value
// for every record and can use records with any declared output type.
fn output(p: &Program, rows: &[Sample], command: bool) -> Result<Output, &'static str> {
    use crate::method::program::{Budget, Kind};
    if command
        && p.definitions
            .get(&p.run)
            .is_some_and(|d| d.input == Kind::Record)
    {
        let mut budget = Budget::new();
        let mut bytes = 2;
        let mut values = Vec::new();
        for row in rows {
            let value = p.evaluate(&row.value, &mut budget)?;
            bytes += value.to_string().len() + 1;
            if bytes > LIMIT {
                return Err("limit");
            }
            values.push(value);
        }
        return Ok(Output::Report(values.into()));
    }
    project(p, rows)
}
pub(super) fn evaluate(lib: &Library, site: &str, rows: Option<Vec<Sample>>) -> Evaluation {
    let program = builtins::resolve(lib, site)?;
    Some(
        rows.ok_or("Need recent evidence for every row")
            .and_then(|rows| {
                let output = output(&program, &rows, commands::scope(lib, site).is_some())?;
                Ok((rows, output))
            }),
    )
}

pub(super) fn monitor(store: Store, rows: &[AgentEntry]) -> Evaluation {
    store.desktop.monitor_rules.with(|b| {
        let lib = &b.rules.library;
        lib.resolve(MONITOR)?;
        evaluate(lib, MONITOR, samples(rows))
    })
}

fn describe(output: &Output) -> String {
    match output {
        Output::Priority(keys) => format!(
            "{} of {} first",
            keys.iter().filter(|k| **k).count(),
            keys.len()
        ),
        Output::Report(value) => value.to_string(),
    }
}

#[derive(Clone, PartialEq)]
pub(crate) struct Origin {
    site: String,
    query: String,
}

impl Origin {
    pub(crate) fn new_command() -> Self {
        Self {
            site: String::new(),
            query: String::new(),
        }
    }

    fn rows(&self, store: Store) -> Option<Vec<Sample>> {
        if self.site != SEARCH && self.site != MONITOR {
            return store
                .desktop
                .monitor_rules
                .with(|b| commands::rows(store, &b.rules.library, &self.site));
        }
        if self.site == SEARCH {
            compose::Frame::at(store, true, self.query.clone()).input()
        } else {
            samples(&modify::baseline(store))
        }
    }
}

pub(super) fn label(store: Store, lib: &Library, site: &'static str, result: Evaluation) -> View {
    let Some(p) = lib.resolve(site) else {
        return view();
    };
    let value = match result {
        Some(Ok((_, v))) => describe(&v),
        _ => "Unavailable · original order kept".into(),
    };
    let origin = Origin {
        site: site.into(),
        query: if site == SEARCH {
            store.palette_query.get()
        } else {
            String::new()
        },
    };
    row()
        .px(px(12.))
        .py(px(4.))
        .gap(px(4.))
        .child(
            button_sized(
                format!("{} · {}", p.run, lib.status(site)),
                Tone::Quiet,
                BtnSize::Xs,
                move || {
                    store.desktop.method_from.set(Some(origin.clone()));
                    store.palette_open.set(true);
                    crate::palette::run(store, &crate::palette::Command::EditDefinition);
                },
            )
            .tooltip(hint("Inspect this result and its command.")),
        )
        .child(scroll().max_h(px(74.)).child(small(value).selectable(true)))
}

pub(super) fn inspection(store: Store) -> Option<View> {
    // Changing bindings closes the panel. Subscribing its outer page to
    // unrelated example edits would reset a built-in trial to the summary.
    let book = store.desktop.monitor_rules.get_untracked();
    let program = book.rules.library.resolve(MONITOR)?;
    if program.definitions.get(&program.run)?.input == crate::method::program::Kind::List {
        return None;
    }
    let rows = modify::baseline(store);
    let mut body = column()
        .gap(px(5.))
        .child(small(
            "Personal priority · true first, ties keep the previous order",
        ))
        .child(caption("Select the command name to edit it"))
        .child(mono_small(json!(program).to_string()).selectable(true));
    match monitor(store, &rows)? {
        Ok((_, Output::Report(_))) => return None,
        Err(reason) => body = body.child(caption(format!("{reason} · previous order kept"))),
        Ok((inputs, Output::Priority(keys))) => {
            for ((row, s), key) in rows.iter().zip(inputs).zip(keys) {
                body = body.child(
                    mono_small(format!("{} · {} → {key}", row.display_title(), s.value))
                        .selectable(true),
                );
            }
        }
    }
    Some(view().child(scroll().max_h(px(220.)).child(body)))
}

#[derive(Clone, PartialEq)]
pub(super) struct Review {
    selected: String,
    query: String,
    base: Book,
    next: Library,
    // One snapshot per changed binding. Any observation drift invalidates acceptance.
    comparisons: Vec<(String, Vec<Sample>, String)>,
}

pub(super) fn compare(
    store: Store,
    base: Book,
    next: Library,
    query: &str,
    selected: &str,
) -> Result<Review, &'static str> {
    book::check_size(&next)?;
    let mut comparisons = vec![];
    for site in [MONITOR, SEARCH]
        .into_iter()
        .chain(commands::catalog(&next).map(|c| c.0))
    {
        let old = builtins::resolve(&base.rules.library, site);
        let new = builtins::resolve(&next, site);
        let old_scope = commands::scope(&base.rules.library, site);
        let scope = commands::scope(&next, site);
        // Review the entire document at the edited binding. Other bindings
        // share its examples and helpers but only need live evidence when
        // their own executable dependency graph or binding changes.
        let unchanged = if site == selected {
            old == new
        } else {
            old.as_ref().map(Program::entry_revision).transpose()?
                == new.as_ref().map(Program::entry_revision).transpose()?
        };
        if unchanged && base.rules.library.status(site) == next.status(site) && old_scope == scope {
            continue;
        }
        let Some(program) = new else { continue };
        let input = if scope.is_some() {
            commands::rows(store, &next, site)
        } else if site == MONITOR {
            samples(&modify::baseline(store))
        } else {
            compose::Frame::at(store, true, query.to_owned()).input()
        };
        let rows = input.ok_or("Need live work with recent, complete evidence")?;
        let previous = old
            .as_ref()
            .and_then(|p| output(p, &rows, scope.is_some()).ok());
        let before = previous
            .as_ref()
            .map(describe)
            .unwrap_or_else(|| "Default or unavailable".into());
        let output = output(&program, &rows, scope.is_some())?;
        if let Some(original) = old.as_ref().filter(|p| p.migrating_to(&program))
            && (!program.retains(original) || previous.as_ref() != Some(&output))
        {
            return Err("Migration changed the result. Keep the old command or use a new name.");
        }
        builtins::validate(site, &program, &output)?;
        let mut diff = format!(
            "{site} · {} · {}\n{before} → {}",
            program.run,
            next.status(site),
            describe(&output)
        );
        if site == selected
            && old
                .as_ref()
                .is_some_and(|p| !p.retains(&program) || !program.retains(p))
        {
            diff.push_str("\nExamples changed");
        }
        if site == SEARCH && !query.trim().is_empty() {
            diff.push_str(&format!("\nSearch · {query} · {} matches", rows.len()));
        }
        if let Some(project) = scope {
            diff.push_str(&format!(
                "\n{} · {} items\n{}",
                project.unwrap_or("All projects"),
                rows.len(),
                commands::inputs(&rows)
            ));
            if let Some(old) = old_scope.filter(|s| *s != project) {
                diff.push_str(&format!(
                    "\nReplaces scope · {} · both versions compared on the new scope",
                    old.unwrap_or("All projects")
                ));
            }
        }
        if next.status(site) != "Pinned" {
            for (name, def) in &program.definitions {
                let saved = base
                    .rules
                    .library
                    .source
                    .as_ref()
                    .and_then(|p| p.definitions.get(name));
                if saved != Some(def) {
                    diff.push_str(&format!(
                        "\n{} {name}",
                        if saved.is_some() { "Update" } else { "Add" }
                    ));
                }
            }
        }
        if let Output::Priority(keys) = output {
            for (i, (row, key)) in rows.iter().zip(keys).enumerate() {
                diff.push_str(&format!("\n{} · {} → {key}", i + 1, row.value));
            }
        }
        comparisons.push((site.into(), rows, diff));
    }
    if comparisons.is_empty() {
        return Err("No change to the selected behavior");
    }
    Ok(Review {
        selected: selected.into(),
        query: query.to_owned(),
        base,
        next,
        comparisons,
    })
}

fn save(store: Store, base: &Book, next: Option<Library>) -> bool {
    if nsh_ui_sdk::is_agent_action_in_progress() {
        return false;
    }
    let book = store.desktop.monitor_rules;
    if book.with_untracked(|b| b == base)
        && let Some(new) = base.methods(next)
    {
        book.set(new);
        store.desktop.monitor_order.set(None);
        store.close_palette();
        true
    } else {
        false
    }
}

fn candidate(
    source: Signal<String>,
    built: Signal<Option<(String, Program)>>,
) -> Result<Program, &'static str> {
    let text = source.get_untracked();
    if text.len() > LIMIT {
        return Err("Document too large");
    }
    let p = if let Some((s, p)) = built.get_untracked()
        && text == s
    {
        p
    } else {
        serde_json::from_str(&text).map_err(|_| "Check the command document")?
    };
    Ok(p)
}
fn preview(
    result: Result<Review, &'static str>,
    review: Signal<Option<Review>>,
    message: Signal<String>,
) {
    match result {
        Ok(r) => {
            review.set(Some(r));
            message.set(String::new());
        }
        Err(e) => {
            review.set(None);
            message.set(e.to_owned());
        }
    }
}
#[cfg(target_os = "macos")]
const START: &str = r#"{"definitions":{"check":{"input":"record","output":"bool","body":{"typescript":"x => x.unknown"}}},"run":"check","examples":[{"run":"check","input":{"unknown":true},"want":true}]}"#;
#[cfg(not(target_os = "macos"))]
const START: &str = r#"{"definitions":{"check":{"input":"record","output":"bool","body":{"field":"unknown"}}},"run":"check"}"#;

pub(crate) fn editor(store: Store) -> View {
    // An Action owns all the evidence needed for a temporary comparison.
    // Unavailable persistent storage only blocks saving and library edits.
    let origin = store.desktop.method_from.get_untracked();
    if origin.is_none()
        && let Some(req) = store.desktop.method_request.get_untracked()
        && let Some(panel) = live::from_action(store, req)
    {
        return panel;
    }
    let base = std::rc::Rc::new(store.desktop.monitor_rules.get_untracked());
    if base.unavailable {
        return column().p(px(16.)).gap(px(9.))
            .child(small("Saved commands unavailable"))
            .child(caption("Alan couldn’t verify your commands. Your original data is unchanged. Close other copies of Alan and retry, or open your previous version."))
            .child(button_sized("Close", Tone::Plain, BtnSize::Xs, move || store.close_palette()));
    }
    let old = &base.rules.library;
    if let Some(from) = &origin
        && commands::scope(old, &from.site).is_some()
    {
        return commands::result(store, from.clone(), base);
    }
    edit(store, base, origin)
}
fn edit(store: Store, base: std::rc::Rc<Book>, origin: Option<Origin>) -> View {
    let old = &base.rules.library;
    let creating = origin.as_ref().is_some_and(|o| o.site.is_empty());
    let answer = origin
        .is_none()
        .then(|| untracked(|| request::answer(store)))
        .flatten();
    let origin = origin
        .filter(|_| !creating)
        .or_else(|| answer.as_ref().map(|a| a.2.clone()));
    let bound = origin
        .as_ref()
        .and_then(|from| builtins::resolve(old, &from.site));
    let source = signal(
        answer
            .as_ref()
            .map(|a| a.1.clone())
            .or_else(|| bound.as_ref().map(|p| json!(p).to_string()))
            .or_else(|| {
                old.source
                    .as_ref()
                    .filter(|_| !creating)
                    .map(|p| json!(p).to_string())
            })
            .unwrap_or_else(|| START.into()),
    );
    let message = signal(String::new());
    let answer = std::rc::Rc::new(answer);
    let mut info = view();
    if let (Some(from), Some(p)) = (&origin, &bound) {
        let data = untracked(|| from.rows(store))
            .map(|rows| rows.into_iter().map(|s| s.value).collect::<Vec<_>>());
        let rev = p.revision().unwrap_or_default();
        info = view().child(
            scroll().max_h(px(85.)).child(
                mono_small(format!(
                    "{} · {} · {} · {}\n{}",
                    from.site,
                    old.status(&from.site),
                    p.run,
                    rev,
                    json!(data)
                ))
                .selectable(true),
            ),
        );
    }
    if answer.is_some() {
        info = row()
            .gap(px(6.))
            .child(caption(
                "Alan’s suggestion · compare it with your work before applying.",
            ))
            .child(button_sized(
                "Discard",
                Tone::Plain,
                BtnSize::Xs,
                move || {
                    store.desktop.method_request.set(None);
                    store.close_palette();
                },
            ));
    }
    let review = signal(None::<Review>);
    let built = signal(None::<(String, Program)>);
    let controls = compile::controls(store, base.clone(), source, built, message);
    let mut buttons = column().gap(px(6.));
    if cfg!(target_os = "macos")
        && answer.is_none()
        && let Some(original) = bound.as_ref()
        && let Some(migrated) = original.as_typescript()
    {
        let before = json!(original).to_string();
        buttons = buttons.child(button_sized(
            "Try as TypeScript",
            Tone::Plain,
            BtnSize::Xs,
            move || {
                if source.get_untracked() != before {
                    message.set("Reopen the original command before converting it.".into());
                    return;
                }
                source.set(json!(migrated).to_string());
                review.set(None);
                message.set("Compare with the original before applying.".into());
            },
        ));
    }
    if let Some(p) = &old.source {
        let mut names = column().gap(px(3.));
        for (name, def) in &p.definitions {
            let mut selected = p.clone();
            selected.run = name.clone();
            names = names.child(button_sized(
                format!("{name} · {:?} → {:?}", def.input, def.output),
                Tone::Plain,
                BtnSize::Xs,
                move || {
                    source.set(json!(selected).to_string());
                    review.set(None);
                    message.set(String::new());
                },
            ));
        }
        buttons = buttons.child(scroll().max_h(px(82.)).child(names));
    }
    buttons = buttons.child(commands::controls(
        store,
        base.clone(),
        source,
        built,
        review,
        message,
        origin.as_ref(),
    ));
    for site in [MONITOR, SEARCH] {
        let mut actions = row().items_center().gap(px(6.));
        if let Some(p) = old.resolve(site) {
            actions = actions
                .child(caption(format!("{} · {}", old.status(site), p.run)))
                .child(button_sized("Load", Tone::Plain, BtnSize::Xs, move || {
                    source.set(json!(p).to_string());
                    review.set(None);
                    message.set(String::new());
                }));
        }
        for (pin, title) in [(false, "Try"), (true, "Try a copy")] {
            let base = base.clone();
            let query = origin
                .as_ref()
                .map(|from| from.query.clone())
                .unwrap_or_default();
            actions = actions.child(button_sized(
                format!("{title} in {site}"),
                Tone::Plain,
                BtnSize::Xs,
                move || {
                    let trial = || {
                        let mut p = candidate(source, built)?;
                        builtins::imports(&base.rules.library, &mut p, pin);
                        let mut lib = base.rules.library.clone();
                        lib.bind(site, p, pin)?;
                        if lib == base.rules.library {
                            return Err("Already in use");
                        }
                        compare(store, (*base).clone(), lib, &query, site)
                    };
                    preview(untracked(trial), review, message);
                },
            ));
        }
        if old.resolve(site).is_some() {
            let base = base.clone();
            actions = actions.child(button_sized(
                "Use default",
                Tone::Plain,
                BtnSize::Xs,
                move || {
                    let mut lib = base.rules.library.clone();
                    lib.detach(site);
                    if !save(store, &base, Some(lib)) {
                        message.set("Reopen to check local changes".into())
                    }
                },
            ));
        }
        buttons = buttons.child(actions);
    }
    if base.rules.undo.is_some() {
        let base = base.clone();
        buttons = buttons.child(button_sized(
            "Undo last change",
            Tone::Plain,
            BtnSize::Xs,
            move || {
                if !save(store, &base, None) {
                    message.set("Reopen to check local changes".into())
                }
            },
        ));
    }
    let content=column().p(px(16.)).gap(px(9.))
        .child(row().items_center().child(small(if creating {"New command"}else{"Edit command"})).child(view().flex_1()).child(
            button_sized("Close",Tone::Plain,BtnSize::Xs,move ||store.close_palette())))
        .child(caption("Try a command to save it in Quick Open. In a view, a test puts matches first and a list command shows a result."))
        .child(commands::function_editor(source,review,message,answer.is_some()))
        .child(caption("Preview first. Applying updates shared definitions by name. A copy stays fixed. Quick Open previews the original matches or all live work if there was no search. This device only."))
        .child(info).child(controls).child(share(store,source,origin.unwrap_or(Origin{site:MONITOR.into(),query:String::new()}))).child(buttons)
        .child(dynamic(move ||caption(message.get())))
        .child(dynamic(move ||{
            let Some(r)=review.get()else{return view()};
            let expected=answer.clone();
            let mut diff=column();
            for (_,_,description) in &r.comparisons{diff=diff.child(mono_small(description.clone()).selectable(true));}
            column().gap(px(8.)).child(scroll().max_h(px(210.)).child(diff))
                .child(button_sized("Apply changes",Tone::Plain,BtnSize::Sm,move ||{
                    let fresh=untracked(||compare(store,r.base.clone(),r.next.clone(),&r.query,&r.selected));
                    if (expected.is_some() && untracked(||request::answer(store))!= *expected) || review.with_untracked(|v|v.as_ref()!=Some(&r))||fresh.as_ref()!=Ok(&r)||!save(store,&r.base,Some(r.next.clone())){
                        review.set(None);message.set("Work or settings changed. Compare again.".into());
                    }
                }))
        }));
    view().child(scroll().max_h(px(560.)).child(content))
}
// The user chooses whether to include a preview of projected values.
fn share(store: Store, source: Signal<String>, origin: Origin) -> View {
    use crate::desktop::point::{Recipient, destination};
    let shown = signal(false);
    let include = signal(false);
    view().child(dynamic(move || {
        if !shown.get() {
            return view().child(button_sized(
                "Ask Alan…",
                Tone::Plain,
                BtnSize::Xs,
                move || shown.set(true),
            ));
        }
        let Some(target) = destination(store) else {
            return view().child(caption("Select a live Agent to ask about a command."));
        };
        let text = source.get();
        let use_values = include.get();
        let toggle = button_sized(
            if use_values {
                "Remove work values"
            } else if origin.site == MONITOR {
                "Include Monitor values…"
            } else if origin.site == SEARCH {
                "Include search values…"
            } else {
                "Include these values…"
            },
            Tone::Plain,
            BtnSize::Xs,
            move || include.set(!use_values),
        );
        let values = if use_values {
            let Some(rows) = origin.rows(store) else {
                return column()
                    .child(toggle)
                    .child(caption("Need recent evidence for every row"));
            };
            Some(rows)
        } else {
            None
        };
        let request = Request::new(store, target.clone(), &text, values, origin.clone());
        let payload = request.payload();
        if payload.len() > 16384 {
            return column()
                .child(toggle)
                .child(caption("Too large. Remove values or shorten the source."));
        }
        let recipient = format!("{} · {} · {}", target.label, target.agent, target.boot);
        column()
            .gap(px(5.))
            .child(toggle)
            .child(caption(format!(
                "Chat · {recipient} · sending shares everything shown below"
            )))
            .child(caption(
                "In your message, ask Alan for a change and a counterexample. Nothing is sent yet.",
            ))
            .child(
                scroll()
                    .max_h(px(110.))
                    .child(mono_small(payload.clone()).selectable(true)),
            )
            .child(button_sized(
                "Add to message",
                Tone::Plain,
                BtnSize::Xs,
                move || {
                    if !untracked(|| request.current(store))
                        || include.get_untracked() != use_values
                        || source.get_untracked() != text
                        || store
                            .draft
                            .with_untracked(|s| crate::canvas::is_composer_command(s))
                    {
                        store.toast.set(Some((
                            "Message or source changed. Review again.".into(),
                            false,
                        )));
                        return;
                    }
                    let scope = crate::canvas::live_scope_key(store);
                    let mut added = Ok(false);
                    store.composer_chips.update(|chips| {
                        added = chips.add_observation(
                            &scope,
                            payload.clone(),
                            "Command".into(),
                            if use_values {
                                "Source, examples and work values"
                            } else {
                                "Source and examples"
                            }
                            .into(),
                            Recipient::Live(target.clone()),
                        )
                    });
                    match added {
                        Ok(_) => {
                            store.desktop.method_request.set(Some(request.clone()));
                            store.close_palette()
                        }
                        Err(msg) => store.toast.set(Some((msg, false))),
                    }
                },
            ))
    }))
}

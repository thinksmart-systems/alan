//! Compose Monitor's pure Tool outcome key with Quick Open's matching work.
//! A binding holds a definition, never the source list or access to a project.
use super::{
    book::Change,
    method::{Binding, Plan},
    *,
};
use crate::{
    palette::{self, Command, Item},
    work::{Choice, Destination},
};

type Selection = Binding<Rule>;

fn exact(w: &Choice, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    w.title.to_lowercase() == query || w.name.to_lowercase() == query
}

fn live(item: &Item) -> Option<&Choice> {
    if let Command::Work(work) = &item.command
        && matches!(&work.destination, Destination::Focus { run, .. } if !run.is_empty())
    {
        return Some(work);
    }
    None
}

#[derive(Clone, PartialEq)]
pub(super) struct Frame {
    query: String,
    book: Book,
    // Retain only the ordered search matches for comparison, never Monitor's view.
    matches: Vec<Item>,
    facts: Vec<Option<Fact>>,
    pub(super) samples: Vec<Option<method::uses::Sample>>,
}

impl Frame {
    pub(super) fn capture(store: Store, reviewing: bool) -> Self {
        Self::at(store, reviewing, store.palette_query.get())
    }

    pub(super) fn at(store: Store, reviewing: bool, query: String) -> Self {
        let preview = store.desktop.editing_method.get();
        let items = palette::items_with_work(store, preview || !query.trim().is_empty());
        let matches = palette::filter(items, &query);
        let book = store.desktop.monitor_rules.get();
        let mut samples = vec![];
        let facts = store.instances.with(|list| {
            let count = matches.iter().filter_map(live).count();
            if count == 0
                || count > modify::LIMIT
                || book.unavailable
                || (!reviewing
                    && book.rules.quick == Binding::Off
                    && book.rules.library.resolve(personal::SEARCH).is_none())
            {
                return vec![];
            }
            matches
                .iter()
                .filter_map(live)
                .map(|choice| {
                    let Destination::Focus { path, run } = &choice.destination else {
                        return None;
                    };
                    let mut owners = list.iter().filter(|i| choice.current(i));
                    let owner = owners.next()?;
                    if owners.next().is_some() || !modify::available(owner) {
                        return None;
                    }
                    let mut row = crate::desktop::agents_monitor::build_entry(owner, path, "");
                    let (_, project, name) = row.stream.as_ref()?;
                    if project != &choice.root.project_key || name != &choice.name {
                        return None;
                    }
                    modify::observe(&mut row, owner);
                    samples.push(
                        personal::sample(&row, exact(choice, &query)).map(|mut value| {
                            value.witness = serde_json::json!([value.witness, run]).to_string();
                            value
                        }),
                    );
                    Fact::capture(&row)
                })
                .collect()
        });
        Self {
            query,
            book,
            matches,
            samples: if samples.len() == facts.len() {
                samples
            } else {
                vec![]
            },
            facts,
        }
    }

    fn source(&self) -> Rule {
        Rule::from_active(self.book.rules.active)
    }

    pub(super) fn input(&self) -> Option<Vec<method::uses::Sample>> {
        if self.samples.is_empty() {
            return None;
        }
        self.samples.iter().cloned().collect()
    }

    fn results(&self) -> Vec<Item> {
        let mut items = self.project(self.book.rules.quick).0;
        if let Some(Ok((rows, output))) =
            personal::evaluate(&self.book.rules.library, personal::SEARCH, self.input())
        {
            output.apply(&rows, &mut items, |item| live(item).is_some());
        }
        items
    }

    fn project(&self, binding: Selection) -> (Vec<Item>, &'static str) {
        let mut items = self.matches.clone();
        if self.book.unavailable {
            return (items, "Local rules unavailable");
        }
        let Some(rule) = binding.resolve(self.source()) else {
            return (items, "Search order");
        };
        if self.facts.is_empty() {
            return (
                items,
                if self.matches.iter().any(|i| live(i).is_some()) {
                    "Over 128 live matches"
                } else {
                    "No live work matches"
                },
            );
        }
        let mut facts = self.facts.iter();

        // A partial hit must never displace an exact one, even if promoted.
        let plan = Plan::build(
            &items,
            |i| live(i).map(|w| exact(w, &self.query)),
            |_| rule.evaluate(*facts.next()?),
        );
        let Some(plan) = plan else {
            return (items, "Missing evidence · search order kept");
        };
        for (item, fact) in items
            .iter_mut()
            .filter(|i| live(i).is_some())
            .zip(&self.facts)
        {
            if fact.is_some_and(|f| f.unknown) {
                item.hint.insert_str(0, "Unknown Tool outcome · ");
            }
        }
        plan.apply(&mut items);
        (items, "Tracked Tool outcomes")
    }
}

fn label(binding: Selection, source: Rule) -> String {
    let name = |r| modify::name(r == Rule::UnknownFirst);
    match binding {
        Binding::Off => "Search order".to_owned(),
        Binding::Follow => format!("Following Monitor · {}", name(source)),
        Binding::Pin(rule) => format!("Pinned · {}", name(rule)),
        Binding::Fork { origin, current } => {
            format!("Fork of {} · {}", name(origin), name(current))
        }
    }
}

/// Re-evaluate for SDK queries even when there is no mounted review panel.
pub(crate) fn quick_matches(store: Store) -> Vec<Item> {
    let frame = Frame::capture(store, false);
    frame.results()
}

pub(crate) fn quick_open(store: Store) -> (Memo<Vec<Item>>, View) {
    let draft = signal(None::<(std::rc::Rc<Frame>, Selection)>);
    let data = computed(move || Frame::capture(store, draft.with(Option::is_some)));
    let results = computed(move || data.with(Frame::results));
    let editor = view().child(dynamic(move || {
        if store.choosing_boot.get().is_some() {
            return view();
        }
        let frame = data.get();
        let book = &frame.book;
        if book.rules.library.resolve(personal::SEARCH).is_some() {
            if !frame.matches.iter().any(|item| live(item).is_some()) {
                return view();
            }
            return personal::label(
                store,
                &book.rules.library,
                personal::SEARCH,
                personal::evaluate(&book.rules.library, personal::SEARCH, frame.input()),
            );
        }
        let active = book.rules.quick;
        let source = frame.source();
        let mut panel = column().px(px(16.)).py(px(6.)).gap(px(5.));
        let Some((base, choice)) = draft.get() else {
            if !frame.matches.iter().any(|i| live(i).is_some()) && active == Binding::Off {
                return view();
            }
            if book.unavailable {
                return panel.child(caption(
                    "Local commands unavailable. Try your previous Alan version.",
                ));
            }
            let status = frame.project(active).1;
            let mut line = row()
                .gap(px(6.))
                .items_center()
                .child(button_sized(
                    "Work order…",
                    Tone::Plain,
                    BtnSize::Xs,
                    move || {
                        let now = untracked(|| Frame::capture(store, true));
                        let binding = now.book.rules.quick;
                        draft.set(Some((std::rc::Rc::new(now), binding)));
                    },
                ))
                .child(caption(label(active, source)));
            if book.rules.previous_quick.is_some() {
                let base = book.clone();
                line = line.child(button_sized(
                    "Undo link",
                    Tone::Plain,
                    BtnSize::Xs,
                    move || {
                        modify::persist(store, &base, Change::UndoBinding, None);
                    },
                ));
            }
            panel = panel.child(line);
            if active != Binding::Off {
                panel = panel.child(caption(status));
            }
            return panel;
        };
        let close = button_sized("Cancel", Tone::Plain, BtnSize::Xs, move || draft.set(None));
        if *base != frame {
            return panel.child(
                row()
                    .child(caption("Results or rule changed. Reopen to compare."))
                    .child(close),
            );
        }
        let option = |title: &'static str, next| {
            let copy = base.clone();
            button_sized(title, Tone::Plain, BtnSize::Xs, move || {
                draft.set(Some((copy.clone(), next)))
            })
        };
        let resolved = choice.resolve(source).unwrap_or(source);
        let mut controls = row()
            .gap(px(5.))
            .child(option("Follow Monitor", Binding::Follow))
            .child(option("Pin revision", Binding::Pin(resolved)))
            .child(option("Fork", choice.fork(source)))
            .child(option("Unlink", Binding::Off));
        if let Binding::Fork { origin, current } = choice {
            let next = Rule::from_active(current == Rule::Original);
            controls = controls.child(option(
                if next == Rule::Original {
                    "Use original order"
                } else {
                    "Use unknown first"
                },
                Binding::Fork {
                    origin,
                    current: next,
                },
            ));
        }
        let (before, _) = frame.project(active);
        let (after, status) = frame.project(choice);
        let moved = before
            .iter()
            .zip(&after)
            .filter(|(a, b)| a.command != b.command)
            .count();
        if let Some((old, new)) = before
            .iter()
            .zip(&after)
            .find(|(a, b)| a.command != b.command)
        {
            panel = panel
                .child(caption(format!("First change · {} → {}", old.label, new.label)).truncate());
        }
        let mut review = row()
            .gap(px(8.))
            .items_center()
            .child(caption(format!("{} moved · {}", moved, status)))
            .child(close);
        if choice != active
            && (choice == Binding::Off
                || (!frame.facts.is_empty() && frame.facts.iter().all(Option::is_some)))
        {
            review = review.child(button_sized(
                "Apply order",
                Tone::Plain,
                BtnSize::Xs,
                move || {
                    if untracked(|| Frame::capture(store, true)) == *base {
                        modify::persist(store, &base.book, Change::Bind(choice), None);
                        draft.set(None);
                    } else {
                        store
                            .toast
                            .set(Some(("Results changed. Compare again.".into(), false)));
                    }
                },
            ));
        }
        panel
            .child(caption(format!(
                "Live matches · {} · evaluator {}",
                label(choice, source),
                &ORDER_REVISION[7..15]
            )))
            .child(controls)
            .child(review)
    }));
    (results, editor)
}

#[cfg(test)]
mod tests;

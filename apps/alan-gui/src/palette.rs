//! ⌘K palette: typed navigation and view actions only. It never answers a
//! request, never evaluates shell text and never fakes an unsupported write.

use nsh_core::element::input;
use nsh_core::prelude::*;

use crate::components::{card, list_row, muted};
use crate::state::Store;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Focus(String),
    Attach(String),
    Scan,
    ToggleXRay,
    CopyAttach,
    Stop,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub label: String,
    pub hint: String,
    pub command: Command,
}

pub fn items(store: Store) -> Vec<Item> {
    let mut out = Vec::new();
    store.instances.with(|list| {
        for i in list {
            out.push(Item {
                label: format!("Focus {}", i.label()),
                hint: i.state_text(),
                command: Command::Focus(i.key().to_string()),
            });
        }
    });
    store.candidates.with(|list| {
        for c in list {
            out.push(Item {
                label: format!("Attach alan · {}", c.short_id()),
                hint: format!("pid {}", c.status.pid),
                command: Command::Attach(c.status.boot_id.clone()),
            });
        }
    });
    out.push(Item {
        label: "Scan for running alan".into(),
        hint: "lists only".into(),
        command: Command::Scan,
    });
    out.push(Item {
        label: "Toggle alan9 X-Ray".into(),
        hint: "⌘I".into(),
        command: Command::ToggleXRay,
    });
    if store.focused().is_some() {
        out.push(Item {
            label: "Copy alan attach command".into(),
            hint: "terminal handoff".into(),
            command: Command::CopyAttach,
        });
        out.push(Item {
            label: "Stop the focused run".into(),
            hint: "machine/ctl interrupt".into(),
            command: Command::Stop,
        });
    }
    out
}

/// Case-insensitive subsequence-free filter: every query word must appear.
pub fn filter(items: Vec<Item>, query: &str) -> Vec<Item> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    items
        .into_iter()
        .filter(|item| {
            let hay = format!("{} {}", item.label, item.hint).to_lowercase();
            words.iter().all(|w| hay.contains(w))
        })
        .collect()
}

fn run(store: Store, command: &Command) {
    match command {
        Command::Focus(key) => store.focus.set(Some(key.clone())),
        Command::Attach(boot) => {
            let candidate = store
                .candidates
                .with_untracked(|l| l.iter().find(|c| &c.status.boot_id == boot).cloned());
            if let Some(candidate) = candidate {
                store.attach(candidate);
            }
        }
        Command::Scan => store.scan(),
        Command::ToggleXRay => store.xray_open.update(|open| *open = !*open),
        Command::CopyAttach => store.copy_attach(),
        Command::Stop => store.interrupt(),
    }
    store.palette_open.set(false);
    store.palette_query.set(String::new());
}

pub fn render(store: Store) -> View {
    let visible = move || filter(items(store), &store.palette_query.get());
    card()
        .w(px(520.0))
        .child(
            input()
                .placeholder("Type a command · Esc closes")
                .auto_focus(true)
                .value(move || store.palette_query.get())
                .on_change(move |v: &str| store.palette_query.set(v.to_string()))
                .on_submit(move |_: &str| {
                    if let Some(first) = visible().into_iter().next() {
                        run(store, &first.command);
                    }
                }),
        )
        .child(each(
            visible,
            |item: &Item| format!("{:?}", item.command),
            move |item, _| {
                let command = item.get().command;
                list_row(|| false, move || run(store, &command))
                    .child(text(move || item.get().label).text_size(px(13.0)))
                    .child(muted(move || item.get().hint))
            },
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(label: &str) -> Item {
        Item {
            label: label.into(),
            hint: String::new(),
            command: Command::Scan,
        }
    }

    #[test]
    fn filter_matches_all_words_case_insensitively() {
        let list = vec![item("Toggle alan9 X-Ray"), item("Scan for running alan")];
        assert_eq!(filter(list.clone(), "xray").len(), 0);
        assert_eq!(filter(list.clone(), "x-ray TOGGLE").len(), 1);
        assert_eq!(filter(list.clone(), "alan").len(), 2);
        assert_eq!(filter(list, "").len(), 2);
    }
}

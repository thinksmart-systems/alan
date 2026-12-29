//! A draft has one caret. It is a hint about an editor, never a
//! destination. Revalidate the draft and the pinned recipient on insertion.
use super::super::agents_monitor::digest;
use super::*;
use nsh_core::element::{Input, Selection};

#[derive(Clone)]
pub(crate) struct Caret {
    scope: String,
    offset: u32,
    revision: String,
}

pub(crate) fn editor(store: Store, blank: Option<Id>, input: Input) -> Input {
    input.on_selection_change(move |selection: &Selection| {
        let (scope, text) = match blank {
            Some(id) => (
                canvas::draft_scope_key(id),
                store
                    .desktop
                    .blank_text
                    .with_untracked(|m| m.get(&id).cloned().unwrap_or_default()),
            ),
            None => (canvas::live_scope_key(store), store.draft.get_untracked()),
        };
        store.desktop.caret.replace(Some(Caret {
            scope,
            offset: selection.end,
            revision: digest(&text),
        }));
    })
}

fn insert(text: &mut String, caret: Option<Caret>, scope: &str, marker: &str) -> Caret {
    let offset = caret
        .filter(|c| c.scope == scope && c.revision == digest(text))
        .map(|c| c.offset);
    let mut units = 0;
    let position = text
        .char_indices()
        .find_map(|(i, c)| {
            if Some(units) == offset {
                return Some(i);
            }
            units += c.len_utf16() as u32;
            None
        })
        .unwrap_or(text.len());
    text.insert_str(position, marker);
    Caret {
        scope: scope.to_string(),
        offset: units + marker.encode_utf16().count() as u32,
        revision: digest(text),
    }
}

impl Recipient {
    pub(crate) fn mark(&self, store: Store, scope: &str, marker: &str, remove: bool) {
        let edit = |text: &mut String| {
            if remove {
                *text = text.replace(marker, "");
            } else if text.trim_start().starts_with(['!', '/']) || !self.valid(store, scope) {
                store.toast.set(Some((
                    "Choose the original chat draft to insert a reference.".into(),
                    false,
                )));
            } else {
                let next = insert(text, store.desktop.caret.get(), scope, marker);
                store.desktop.caret.replace(Some(next));
            }
        };
        match self {
            Self::Live(_) if canvas::live_scope_key(store) == scope => store.draft.update(edit),
            Self::Draft(id, _) => store
                .desktop
                .blank_text
                .update(|m| edit(m.entry(*id).or_default())),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn insert_after_non_bmp_character_and_never_cut_another_draft() {
        let mut text = "把🦀放在前面".to_string();
        let caret = Caret {
            scope: "first".into(),
            offset: 3,
            revision: digest(&text),
        };
        let next = insert(&mut text, Some(caret), "first", "〔a〕");
        assert_eq!(text, "把🦀〔a〕放在前面");
        let next = insert(&mut text, Some(next), "first", "〔b〕");
        assert_eq!(text, "把🦀〔a〕〔b〕放在前面");
        insert(&mut text, Some(next), "other", "〔c〕");
        assert!(text.ends_with("面〔c〕"));
    }
}

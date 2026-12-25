//! The frame surrounds the board. Its preferences never belong to individual tiles.
use super::{Desktop, Store};
use crate::{components::*, prefs::Look};
use nsh_core::prelude::*;

impl Desktop {
    pub(crate) fn look(self) -> Look {
        self.board.with(|b| b.look)
    }
    pub(crate) fn apply_look(self, update: impl FnOnce(&mut Look)) {
        let gap = self.board.with_untracked(|b| b.gap());
        self.board.update(|b| update(&mut b.look));
        if self.board.with_untracked(|b| b.gap()) != gap {
            self.reveal.update(|n| *n += 1);
        }
    }
    pub(super) fn frame(self) -> Hsla {
        if self.look().klein {
            hex(0x002fa7)
        } else if is_dark() {
            hex(0x111317)
        } else {
            hex(0xf3f4f7)
        }
    }
    pub(crate) fn on_frame(self) -> Hsla {
        if self.look().klein {
            hex(0xffffff)
        } else {
            ink::text()
        }
    }
    pub(crate) fn frame_hover(self) -> Hsla {
        if self.look().klein {
            hexa(0xffffff24)
        } else {
            ink::select()
        }
    }
    pub(crate) fn composer_height(self, draft: &str) -> Points {
        // Keep single-line drafts quiet while preserving up to four visible lines.
        let extra = draft.matches('\n').take(3).count() as f32;
        px(if self.look().compact { 22. } else { 28. } + 19. * extra)
    }

    pub(super) fn tag_height(self) -> f32 {
        if self.look().compact { 29. } else { 33. }
    }
}

impl Store {
    pub(crate) fn set_klein(self) {
        self.theme.set(crate::state::ThemeMode::Light);
        self.change_look(|look| look.klein = true);
    }

    pub(crate) fn change_look(self, update: impl FnOnce(&mut Look)) {
        self.desktop.apply_look(update);
        self.persist_prefs();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ThemeMode;

    #[test]
    fn appearance_changes_reflow_the_board_without_replacing_tiles_or_drafts() {
        let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            super::super::install(store);
            (view(), store)
        });
        harness.with_agent(move |_| {
            let d = store.desktop;
            store.new_view();
            let id = d.active_id().expect("draft");
            d.blank_text.update(|m| {
                m.insert(id, "line one\nline two".into());
            });
            store.open_settings();
            let settings = d.active_id().expect("settings");
            store.set_klein();
            assert_eq!(store.theme.get(), ThemeMode::Light);
            assert!(d.look().klein);
            store.change_look(|l| l.compact = true);
            assert_eq!(d.board.with(|b| b.gap()), 4.);
            store.change_look(|l| l.gap = Some(8));
            store.set_theme(ThemeMode::Dark);
            assert!(!d.look().klein);
            store.activate(id);
            store.open_settings();
            let b = d.board.get();
            assert_eq!(b.active, Some(settings));
            assert_eq!(
                b.visible().map(|t| t.id).collect::<Vec<_>>(),
                [id, settings]
            );
            assert_eq!(b.start(settings), b.width(b.tile(id).expect("draft")) + 16.);
            assert_eq!(b.extent(), b.viewport);
            assert_eq!(d.blank_text.get()[&id], "line one\nline two");
            assert!(d.composer_height("a\nb").0 > d.composer_height("a").0);
        });
    }
}

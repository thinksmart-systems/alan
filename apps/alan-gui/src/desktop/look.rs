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
    pub(crate) fn composer_height_for(self, draft: &str, width: f32) -> Points {
        // Keep single-line drafts quiet while auto-growing across soft-wrapped lines (up to 6).
        let extra = estimate_composer_lines(draft, width).saturating_sub(1) as f32;
        px(if self.look().compact { 22. } else { 28. } + 19. * extra)
    }

    pub(crate) fn composer_height(self, draft: &str, id: Option<super::Id>) -> Points {
        let avail = self.board.with(|b| {
            let tile_w = id
                .and_then(|id| b.tile(id))
                .or_else(|| {
                    self.owner.with(|owner| {
                        b.visible()
                            .filter(|t| &t.target == owner)
                            // Match owns_canvas: use the active copy, then the first visible one.
                            .min_by_key(|t| Some(t.id) != b.active)
                    })
                })
                .map(|t| b.width(t))
                .unwrap_or(b.viewport);
            (tile_w.min(776.) - 52.).max(180.)
        });
        self.composer_height_for(draft, avail)
    }

    pub(super) fn tag_height(self) -> f32 {
        if self.look().compact { 29. } else { 33. }
    }
}

pub(crate) fn estimate_composer_lines(draft: &str, width: f32) -> usize {
    const MAX_LINES: usize = 6;
    let cols = ((width / 7.8).floor() as usize).max(16);
    let mut total = 0usize;
    for segment in draft.split('\n') {
        let line_cols: usize = segment
            .chars()
            .map(|ch| if ch.is_ascii() { 1 } else { 2 })
            .sum();
        total += if line_cols == 0 {
            1
        } else {
            line_cols.div_ceil(cols)
        };
        if total >= MAX_LINES {
            return MAX_LINES;
        }
    }
    total.clamp(1, MAX_LINES)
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
    fn draft_uses_the_first_visible_copy_after_switching_to_files() {
        let (mut harness, d) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new().desktop));
        harness.with_agent(move |_| {
            let target = crate::desktop::Target::Agent("boot".into(), "/agent/8".into());
            d.owner.set(target.clone());
            let text = "看".repeat(45);
            d.board.update(|b| {
                b.viewport = 1500.;
                b.open(target.clone(), false);
                b.open(target, true);
            });
            let narrow = d.composer_height(&text, None);
            d.board.update(|b| {
                b.open(crate::desktop::Target::Namespace("boot".into()), false);
            });
            assert!(d.composer_height(&text, None).0 < narrow.0);
        });
    }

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
            assert!(b.extent() > b.viewport);
            assert_eq!(d.blank_text.get()[&id], "line one\nline two");
            assert!(d.composer_height("a\nb", Some(id)).0 > d.composer_height("a", Some(id)).0);
        });
    }

    #[test]
    fn composer_height_auto_grows_on_soft_wrap_and_caps_at_six_lines() {
        assert_eq!(estimate_composer_lines("", 600.), 1);
        assert_eq!(estimate_composer_lines("short line", 600.), 1);
        // ~240 ASCII chars at 320px (~41 cols) wraps across 6 lines without explicit newlines.
        let long_para = "word ".repeat(50);
        assert!(estimate_composer_lines(&long_para, 320.) > 1);
        assert_eq!(estimate_composer_lines(&long_para, 320.), 6);
        assert_eq!(estimate_composer_lines(&"a".repeat(2000), 400.), 6);
        assert_eq!(estimate_composer_lines("a\nb\nc\nd\ne\nf\ng\nh", 600.), 6);
    }
}

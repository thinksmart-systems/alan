//! Low-frequency full-width `Changes` (Diff) view (`⌘D`, `Esc` returns to Chat).
//! Projects `/mnt/branch` CoW / git-worktree diff summaries, changed files,
//! and patch lines without any manual `Apply Back` affordance.

use nsh_core::prelude::*;
use nsh_ui_sdk::{ButtonParts, TabsParts, use_part};

use crate::agent_bridge::ids;
use crate::components::*;
use crate::model::{
    BranchInfo, ChangedFile, IsolationBacking, content_hash, is_passing_branch_check,
};
use crate::state::{StageTab, Store};

pub fn backing_display(backing: Option<IsolationBacking>) -> (&'static str, bool) {
    match backing {
        Some(IsolationBacking::Cow) => ("Isolated · CoW", false),
        Some(IsolationBacking::GitWorktree) => ("backing: git-worktree fallback", true),
        Some(IsolationBacking::Shared) => ("Shared", false),
        Some(IsolationBacking::ReadOnly) => ("Read-Only", false),
        None => ("Branch", false),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiffLineTone {
    Header,
    Hunk,
    Add,
    Remove,
    Context,
}

fn classify_diff_line(line: &str) -> DiffLineTone {
    if line.starts_with("diff --git")
        || line.starts_with("index ")
        || line.starts_with("--- ")
        || line.starts_with("+++ ")
    {
        DiffLineTone::Header
    } else if line.starts_with("@@") {
        DiffLineTone::Hunk
    } else if line.starts_with('+') {
        DiffLineTone::Add
    } else if line.starts_with('-') {
        DiffLineTone::Remove
    } else {
        DiffLineTone::Context
    }
}

fn sorted_branches(mut branches: Vec<BranchInfo>) -> Vec<BranchInfo> {
    branches.sort_by_key(|b| (b.status != "selected", b.name.clone()));
    branches
}

fn branch_card_key(branch: &BranchInfo) -> (String, u64) {
    (branch.name.clone(), content_hash(branch))
}

fn diff_file_matches(selected: Option<&str>, file_path: &str) -> bool {
    fn norm(s: &str) -> &str {
        s.trim()
            .trim_start_matches("./")
            .trim_start_matches("a/")
            .trim_start_matches("b/")
    }
    let Some(target) = selected.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let a = norm(target);
    let b = norm(file_path);
    !a.is_empty() && (a == b || b.ends_with(&format!("/{a}")) || a.ends_with(&format!("/{b}")))
}

fn extract_git_diff_section_path(header_line: &str) -> Option<&str> {
    let rest = header_line.strip_prefix("diff --git ")?;
    let mut parts = rest.split_whitespace();
    let _lhs = parts.next()?;
    let rhs = parts.next()?;
    Some(rhs.strip_prefix("b/").unwrap_or(rhs))
}

fn filter_diff_lines_for_file(lines: &[String], selected: Option<&str>) -> (Vec<String>, bool) {
    let Some(target) = selected.map(str::trim).filter(|s| !s.is_empty()) else {
        return (lines.to_vec(), false);
    };
    if !lines.iter().any(|l| l.starts_with("diff --git ")) {
        return (lines.to_vec(), false);
    }
    let mut matched = Vec::new();
    let mut in_section = false;
    for line in lines {
        if let Some(section_path) = extract_git_diff_section_path(line) {
            in_section = diff_file_matches(Some(target), section_path);
        }
        if in_section {
            matched.push(line.clone());
        }
    }
    if matched.is_empty() {
        (lines.to_vec(), false)
    } else {
        (matched, true)
    }
}

pub fn render(store: Store) -> View {
    let stage_tabs = use_part::<TabsParts>(ids::STAGE_TAB);
    let open_editor = use_part::<ButtonParts>(ids::STAGE_OPEN_EDITOR);
    let branches = move || {
        store
            .focused()
            .map(|i| sorted_branches(i.snap.branches))
            .unwrap_or_default()
    };

    let back_btn = if let Some(tabs) = &stage_tabs {
        tabs.bind_trigger(
            button_sized_view("← Back to Chat", Tone::Plain, BtnSize::Sm),
            "conversation",
            "Chat",
        )
    } else {
        button_sized("← Back to Chat", Tone::Plain, BtnSize::Sm, move || {
            store.stage_tab.set(StageTab::Conversation);
        })
    };
    let editor_btn = if let Some(ed) = &open_editor {
        ed.bind_trigger(button_sized_view(
            "Open in Editor ↗",
            Tone::Plain,
            BtnSize::Sm,
        ))
    } else {
        button_sized("Open in Editor ↗", Tone::Plain, BtnSize::Sm, move || {
            store.open_in_editor()
        })
    };

    let header = row()
        .gap(px(10.0))
        .child(back_btn.gap(px(6.0)).child(kbd("Esc")))
        .child(
            column()
                .gap(px(1.5))
                .child(section("Changes · Full-Width Diff"))
                .child(path(move || {
                    if let Some(i) = store.focused() {
                        format!("{} · /mnt/branch", i.label())
                    } else if let Some(p) = store.focused_project() {
                        format!("{} · /mnt/branch (idle)", p.display_name())
                    } else {
                        "/mnt/branch".into()
                    }
                })),
        )
        .child(view().flex_1())
        .child(editor_btn);

    let body_col = column()
        .w_full()
        .gap(px(14.0))
        .px(px(24.0))
        .py(px(18.0))
        .child(header)
        .child(divider_h())
        .child(when(
            move || branches().is_empty(),
            move || empty_changes_card(store),
        ))
        .child(each(branches, branch_card_key, move |item, _| {
            branch_card(store, item.get())
        }));

    view()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .child(scroll().flex_1().min_h(px(0.0)).child(body_col))
}

fn empty_changes_card(store: Store) -> View {
    let stage_tabs = use_part::<TabsParts>(ids::STAGE_TAB);
    let open_editor = use_part::<ButtonParts>(ids::STAGE_OPEN_EDITOR);
    let tape_btn = if let Some(tabs) = &stage_tabs {
        tabs.bind_trigger(
            button_sized_view("Inspect Tape (⌘T)", Tone::Plain, BtnSize::Sm),
            "tape",
            "Tape",
        )
    } else {
        button_sized("Inspect Tape (⌘T)", Tone::Plain, BtnSize::Sm, move || {
            store.stage_tab.set(StageTab::Tape);
        })
    };
    let editor_btn = if let Some(ed) = &open_editor {
        ed.bind_trigger(button_sized_view(
            "Open in Editor ↗",
            Tone::Quiet,
            BtnSize::Sm,
        ))
    } else {
        button_sized("Open in Editor ↗", Tone::Quiet, BtnSize::Sm, move || {
            store.open_in_editor()
        })
    };
    card()
        .p(px(18.0))
        .gap(px(10.0))
        .child(
            row()
                .gap(px(8.0))
                .child(view().w(px(6.0)).h(px(6.0)).rounded(px(3.0)).bg(ink::run()))
                .child(body("No branch diff to display").font_weight(FontWeight::SEMIBOLD)),
        )
        .child(small(
            "No branch evidence is available. Check Tape for actions on this Agent.",
        ))
        .child(
            row()
                .pt(px(4.0))
                .gap(px(8.0))
                .child(tape_btn)
                .child(editor_btn),
        )
}

fn pill(label: String, fg: Hsla, bg: Hsla, border: Hsla) -> View {
    view()
        .px(px(6.0))
        .py(px(2.0))
        .rounded(px(crate::components::R_MD))
        .border_1()
        .border_color(border)
        .bg(bg)
        .child(
            text(label)
                .font_family(MONO)
                .tabular_nums()
                .text_size(px(ts::CAPTION))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg),
        )
}

fn branch_card(store: Store, branch: BranchInfo) -> View {
    let (backing_text, is_fallback) = backing_display(branch.backing_kind);
    let backing_pill = if is_fallback {
        pill(
            backing_text.into(),
            ink::wait(),
            ink::warn_wash(),
            ink::line(),
        )
    } else {
        pill(
            backing_text.into(),
            ink::accent(),
            ink::accent_wash(),
            ink::line(),
        )
    };

    let status_pill = pill(
        branch.status.clone(),
        if branch.status == "selected" {
            ink::run()
        } else {
            ink::muted()
        },
        if branch.status == "selected" {
            ink::run_wash()
        } else {
            ink::well()
        },
        ink::line(),
    );

    let mut head_row = row()
        .gap(px(8.0))
        .child(body(branch.name.clone()).font_weight(FontWeight::SEMIBOLD))
        .child(backing_pill)
        .child(status_pill);

    if let Some(base) = branch.base.clone() {
        head_row = head_row.child(caption(format!("base: {base}")));
    }
    if let Some(ws_ref) = branch.workspace_ref.clone() {
        head_row = head_row.child(path(ws_ref));
    }
    head_row = head_row.child(view().flex_1());

    let mut out = card().p(px(14.0)).gap(px(10.0)).child(head_row);
    if branch.workspace_ref.is_some() || branch.base.is_some() {
        let revision = branch.root.as_deref().unwrap_or("revision unavailable");
        out = out.child(mono_small(format!(
            "{} · {revision}",
            branch.delivery.label()
        )));
    }

    if branch.summary.is_some() || branch.diff_summary.is_some() || branch.checks_summary.is_some()
    {
        let mut meta = column().gap(px(4.0));
        if let Some(summary) = branch.summary.clone() {
            meta = meta.child(body(summary));
        }
        if let Some(diff_summary) = branch.diff_summary.clone() {
            meta = meta.child(mono(diff_summary).text_color(ink::muted()));
        }
        if let Some(checks) = branch.checks_summary.clone() {
            let (label, fg, bg, border) = if is_passing_branch_check(&checks) {
                (
                    format!("✓ {checks}"),
                    ink::run(),
                    ink::run_wash(),
                    ink::run_border(),
                )
            } else {
                (checks, ink::muted(), ink::well(), ink::line())
            };
            meta = meta.child(row().gap(px(6.0)).child(pill(label, fg, bg, border)));
        }
        out = out.child(hairline()).child(meta);
    }

    if !branch.changed_files.is_empty() {
        let mut files_col = column().gap(px(4.0)).child(section("Changed Files"));
        for file in branch.changed_files {
            files_col = files_col.child(changed_file_row(store, file));
        }
        out = out.child(hairline()).child(files_col);
    }

    if !branch.diff_lines.is_empty() {
        let all_diff_lines = branch.diff_lines;
        let filter_banner = when(
            {
                let lines = all_diff_lines.clone();
                move || {
                    let sel = store.viewport_diff_file.get();
                    filter_diff_lines_for_file(&lines, sel.as_deref()).1
                }
            },
            move || {
                row()
                    .gap(px(8.0))
                    .pb(px(4.0))
                    .child(caption(move || {
                        format!(
                            "Focused file: {}",
                            store.viewport_diff_file.get().unwrap_or_default()
                        )
                    }))
                    .child(view().flex_1())
                    .child(button_sized(
                        "Show all",
                        Tone::Quiet,
                        BtnSize::Xs,
                        move || {
                            store.viewport_diff_file.set(None);
                        },
                    ))
            },
        );
        let diff_col = column().gap(px(0.0)).child(filter_banner).child(each(
            move || {
                let sel = store.viewport_diff_file.get();
                filter_diff_lines_for_file(&all_diff_lines, sel.as_deref())
                    .0
                    .into_iter()
                    .enumerate()
                    .collect::<Vec<_>>()
            },
            |(idx, line): &(usize, String)| (*idx, line.clone()),
            move |item, _| diff_line_row(item.get().1),
        ));
        out = out.child(hairline()).child(
            view()
                .w_full()
                .p(px(10.0))
                .rounded(px(crate::components::R_MD))
                .border_1()
                .border_color(ink::line())
                .bg(ink::well())
                .child(diff_col),
        );
    }

    out
}

fn changed_file_row(store: Store, file: ChangedFile) -> View {
    let badge_color = match file.kind.as_str() {
        "A" => ink::run(),
        "D" => ink::danger(),
        "M" => ink::accent(),
        _ => ink::muted(),
    };
    let file_path = file.path.clone();
    let match_path = file.path.clone();
    let click_path = file.path.clone();
    row()
        .gap(px(8.0))
        .px(px(6.0))
        .py(px(3.0))
        .rounded(px(crate::components::R_MD))
        .border_1()
        .border_color(move || {
            if diff_file_matches(store.viewport_diff_file.get().as_deref(), &match_path) {
                ink::accent_border()
            } else {
                ink::clear()
            }
        })
        .bg(move || {
            if diff_file_matches(store.viewport_diff_file.get().as_deref(), &file_path) {
                ink::accent_wash()
            } else {
                ink::well()
            }
        })
        .cursor_pointer()
        .hover(|s| s.bg(ink::hover()))
        .on_press(move || {
            store.viewport_diff_file.update(|cur| {
                if diff_file_matches(cur.as_deref(), &click_path) {
                    *cur = None;
                } else {
                    *cur = Some(click_path.clone());
                }
            });
        })
        .child(
            text(file.kind)
                .font_family(MONO)
                .text_size(px(ts::CAPTION))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(badge_color),
        )
        .child(mono(file.path))
}

fn diff_line_row(line: String) -> View {
    let tone = classify_diff_line(&line);
    let (fg, bg) = match tone {
        DiffLineTone::Header => (ink::muted(), ink::clear()),
        DiffLineTone::Hunk => (ink::accent(), ink::accent_wash()),
        DiffLineTone::Add => (ink::run(), ink::run_wash()),
        DiffLineTone::Remove => (ink::danger(), ink::danger_wash()),
        DiffLineTone::Context => (ink::text(), ink::clear()),
    };
    let mut line_view = view().w_full().px(px(6.0)).py(px(1.0)).bg(bg).child(
        text(line)
            .font_family(MONO)
            .tabular_nums()
            .text_size(px(11.0))
            .line_height(px(16.0))
            .text_color(fg)
            .selectable(true),
    );
    if tone == DiffLineTone::Header {
        line_view = line_view.pt(px(3.0));
    }
    line_view
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backing_display_maps_cow_and_fallback_honestly() {
        assert_eq!(
            backing_display(Some(IsolationBacking::Cow)),
            ("Isolated · CoW", false)
        );
        assert_eq!(
            backing_display(Some(IsolationBacking::GitWorktree)),
            ("backing: git-worktree fallback", true)
        );
        assert_eq!(backing_display(None), ("Branch", false));
    }

    #[test]
    fn diff_line_classification_identifies_syntax_tones() {
        assert_eq!(
            classify_diff_line("diff --git a/src/lib.rs b/src/lib.rs"),
            DiffLineTone::Header
        );
        assert_eq!(classify_diff_line("@@ -10,4 +10,6 @@"), DiffLineTone::Hunk);
        assert_eq!(classify_diff_line("+    let x = 1;"), DiffLineTone::Add);
        assert_eq!(classify_diff_line("-    let x = 0;"), DiffLineTone::Remove);
        assert_eq!(
            classify_diff_line("     fn main() {}"),
            DiffLineTone::Context
        );
    }

    #[test]
    fn sorted_branches_puts_selected_first() {
        let mk = |name: &str, status: &str| BranchInfo {
            root: Some("fixture".into()),
            delivery: Default::default(),
            name: name.into(),
            status: status.into(),
            base: None,
            backing_kind: None,
            workspace_ref: None,
            summary: None,
            diff_summary: None,
            checks_summary: None,
            changed_files: Vec::new(),
            diff_lines: Vec::new(),
        };
        let sorted = sorted_branches(vec![mk("b", "merged"), mk("a", "selected")]);
        assert_eq!(sorted[0].name, "a");
        assert_eq!(sorted[1].name, "b");
    }

    #[test]
    fn branch_card_key_invalidates_when_checks_or_summary_change() {
        let base = BranchInfo {
            root: Some("fixture".into()),
            delivery: Default::default(),
            name: "cand-1".into(),
            status: "active".into(),
            base: Some("main".into()),
            backing_kind: Some(IsolationBacking::Cow),
            workspace_ref: Some("ws-1".into()),
            summary: Some("Initial verdict".into()),
            diff_summary: Some("1 file changed".into()),
            checks_summary: Some("cargo test ok".into()),
            changed_files: vec![ChangedFile {
                kind: "M".into(),
                path: "src/lib.rs".into(),
            }],
            diff_lines: vec!["+let a = 1;".into()],
        };
        let mut updated_checks = base.clone();
        updated_checks.checks_summary = Some("cargo test failed".into());
        assert_ne!(branch_card_key(&base), branch_card_key(&updated_checks));

        let mut updated_summary = base.clone();
        updated_summary.summary = Some("Updated verdict".into());
        assert_ne!(branch_card_key(&base), branch_card_key(&updated_summary));
    }

    #[test]
    fn viewport_diff_file_matches_and_filters_diff_sections() {
        assert!(diff_file_matches(Some("src/lib.rs"), "src/lib.rs"));
        assert!(diff_file_matches(Some("lib.rs"), "src/lib.rs"));
        assert!(diff_file_matches(Some("b/src/lib.rs"), "src/lib.rs"));
        assert!(!diff_file_matches(Some("src/main.rs"), "src/lib.rs"));

        let diff = vec![
            "diff --git a/src/a.rs b/src/a.rs".into(),
            "+let a = 1;".into(),
            "diff --git a/src/b.rs b/src/b.rs".into(),
            "+let b = 2;".into(),
        ];
        let (filtered, is_filtered) = filter_diff_lines_for_file(&diff, Some("src/b.rs"));
        assert!(is_filtered);
        assert_eq!(
            filtered,
            vec!["diff --git a/src/b.rs b/src/b.rs", "+let b = 2;"]
        );

        let (fallback, fallback_filtered) =
            filter_diff_lines_for_file(&diff, Some("src/missing.rs"));
        assert!(!fallback_filtered);
        assert_eq!(fallback, diff);
    }
}

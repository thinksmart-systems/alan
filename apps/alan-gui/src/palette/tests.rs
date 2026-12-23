use super::*;
use std::path::{Path, PathBuf};

#[test]
fn move_highlight_index_navigates_arrows_home_and_end() {
    assert_eq!(move_highlight_index(0, 0, "ArrowDown"), None);
    assert_eq!(move_highlight_index(0, 3, "ArrowDown"), Some(1));
    assert_eq!(move_highlight_index(2, 3, "ArrowDown"), Some(0));
    assert_eq!(move_highlight_index(0, 3, "ArrowUp"), Some(2));
    assert_eq!(move_highlight_index(2, 3, "Home"), Some(0));
    assert_eq!(move_highlight_index(0, 3, "End"), Some(2));
    assert_eq!(move_highlight_index(1, 3, "Escape"), None);
}

#[test]
fn background_process_reveal_reuses_the_tile_and_refuses_a_stale_choice() {
    use crate::agent_bridge::tests::mock_live_instance;
    use nsh_ui_sdk::AgentCoreHarness;
    let (mut harness, store) = AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        (view(), store)
    });
    harness.with_agent(move |_| {
        let mut i = mock_live_instance("first", "/agent/8", "/agent/8");
        let mut other = mock_live_instance("second", "/agent/8", "/agent/8");
        let child = crate::model::ProcessNode {
            pid: 33,
            agent_path: "/agent/33".into(),
            parent_pid: Some(8),
            title: "background".into(),
            status: "running".into(),
        };
        i.snap.processes.push(child.clone());
        other.snap.processes.push(child);
        store.instances.set(vec![i, other]);
        store.open_agent("first".into(), "/agent/8".into(), false);
        let find = |boot: &str| {
            items(store)
                .into_iter()
                .find(|item| {
                    matches!(&item.command,
                Command::Agent(k, p) if k == boot && p == "/agent/33")
                })
                .unwrap()
                .command
        };
        let active = store.focus_view();
        run(store, &Command::ToggleDesktop);
        assert_eq!(store.focus_view()["kind"], "overview");
        assert_eq!(store.focused().unwrap().key(), "first");
        store.toggle_desktop();
        assert_eq!(store.focus_view(), active);
        let options = items(store);
        let history = options.iter().find(|i| matches!(&i.command, Command::Namespace(path) if path == crate::desktop::HISTORY)).unwrap();
        assert_eq!(history.command.section().1, "Saved work");
        assert_eq!(find("first").section().1, "Open now");
        assert!(!options.iter().any(|i| matches!(&i.command,Command::Focus(k) if k=="first")));
        let stale = find("second");
        let live = find("first");
        assert_eq!(crate::desktop::window_commands(store).len(), 1);
        assert_eq!(store.focused().unwrap().agent_path(), "/agent/8");
        run(store, &live);
        assert_eq!(store.focused().unwrap().agent_path(), "/agent/33");
        store.reveal_process("first", "/agent/33");
        assert_eq!(crate::desktop::window_commands(store).len(), 2);
        store
            .instances
            .update(|list| list[1].snap.processes[0].status = "exited".into());
        run(store, &stale);
        assert_eq!(store.focus.get_untracked().as_deref(), Some("first"));
        assert_eq!(crate::desktop::window_commands(store).len(), 2);
        assert!(matches!(store.toast.get_untracked(), Some((_, false))));
    });
}

#[test]
fn directory_selection_requires_a_boot_and_rejects_a_disappearing_choice() {
    use crate::agent_bridge::tests::mock_live_instance;
    use crate::cli_bridge::ProjectRecordDto;
    use nsh_ui_sdk::AgentCoreHarness;
    let (mut harness, store) = AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        (view(), store)
    });
    harness.with_agent(move |_| {
        let root = PathBuf::from("/fixture/same");
        let project = ProjectRecordDto {
            project_key: "project".into(),
            canonical_root_path: root.clone(),
            grant_ref: None,
            counts: Default::default(),
            active_non_archived: 0,
            unread_inbox_count: 0,
            streams: vec![],
        };
        let make = |key| {
            let mut i = mock_live_instance(key, "/agent/8", "/agent/8");
            i.project_dir = Some(root.clone());
            i
        };
        let mut chat = make("ephemeral");
        chat.ephemeral = true;
        chat.project_dir = None;
        assert!(filter(items(store), "new workstream").is_empty());
        store.projects.set(vec![project.clone()]);
        store.selected_project.set(Some("project".into()));
        store.quick("new workstream");
        let choices = filter(items(store), &store.palette_query.get_untracked());
        assert_eq!(choices.len(), 1);
        run(store, &choices[0].command);
        assert!(store.workstream_form_open.get_untracked());
        assert!(!store.palette_open.get_untracked());
        crate::handle_escape(store);
        assert!(!store.workstream_form_open.get_untracked());
        store.selected_project.set(None);
        store
            .instances
            .set(vec![make("boot-one"), make("boot-two"), chat]);
        store.focus.set(Some("boot-two".into()));
        assert_eq!(
            store.instance_for_project(&project).unwrap().key(),
            "boot-two"
        );
        store.focus.set(None);
        store.draft.set("keep".into());
        assert!(store.instance_for_project(&project).is_none());
        run(store, &Command::SelectProject("project".into()));
        assert!(store.palette_open.get_untracked());
        let choices = items(store);
        assert_eq!(choices.len(), 2);
        assert!(choices[1].label.contains("boot-two"));
        assert!(
            store
                .submit_confirmed(
                    crate::state::ConfirmedSubmitTarget::Project {
                        project_key: "project".into()
                    },
                    "hello".into(),
                    false,
                    vec![]
                )
                .is_err()
        );
        store.instances.update(|rows| {
            rows.remove(1);
        });
        run(store, &choices[1].command);
        assert_eq!(store.focus.get_untracked(), None);
        assert_eq!(store.draft.get_untracked(), "keep");
        assert_eq!(
            store.instance_for_project(&project).unwrap().key(),
            "boot-one"
        );
    });
}

fn item(label: &str) -> Item {
    Item {
        label: label.into(),
        hint: String::new(),
        command: Command::Scan,
    }
}

#[test]
fn filter_matches_all_words_case_insensitively() {
    let list = vec![
        item("Toggle Right Inspector"),
        item("Rescan projects and terminals"),
    ];
    assert_eq!(filter(list.clone(), "missing").len(), 0);
    assert_eq!(filter(list.clone(), "right inspector").len(), 1);
    assert_eq!(filter(list, "projects").len(), 1);
}

#[test]
fn tilde_expansion_and_mount_candidate_filtering_work() {
    let home = Path::new("/Users/tester");
    assert_eq!(
        expand_tilde("~", Some(home)),
        PathBuf::from("/Users/tester")
    );
    assert_eq!(
        expand_tilde("~/dev/alan", Some(home)),
        PathBuf::from("/Users/tester/dev/alan")
    );
    assert_eq!(
        expand_tilde("/tmp/work", Some(home)),
        PathBuf::from("/tmp/work")
    );

    let cands = vec![
        MountCandidate {
            path: PathBuf::from("/Users/tester/dev/alan"),
            label: "alan".into(),
            source: "recent".into(),
        },
        MountCandidate {
            path: PathBuf::from("/Users/tester/notes"),
            label: "notes".into(),
            source: "home".into(),
        },
    ];
    let matched = filter_mount_candidates(cands.clone(), "~/dev/al", Some(home));
    assert_eq!(matched.len(), 1);
    assert_eq!(matched[0].label, "alan");

    let by_word = filter_mount_candidates(cands, "notes", Some(home));
    assert_eq!(by_word.len(), 1);
    assert_eq!(by_word[0].label, "notes");
}

#[test]
fn model_settings_remain_searchable_by_purpose_and_role() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        for query in [
            "Jev",
            "decision model",
            "deliberation",
            "System 1",
            "system2",
        ] {
            let hits = filter(items(store), query);
            assert_eq!(
                hits.iter()
                    .filter(|item| matches!(item.command, Command::Models))
                    .count(),
                1,
                "{query}"
            );
        }
    });
}

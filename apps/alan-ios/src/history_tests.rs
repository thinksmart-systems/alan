#![allow(clippy::unwrap_used, reason = "fixture setup and assertions")]

use std::sync::Arc;

use alan_ap::{
    Fid,
    FileKind::{Dir, File},
    FileServer, InProcessTransport,
    reference::MemFs,
};
use serde_json::{Value, json};

use super::*;

const ACTIVITY: &str = "/agent/42/machine/ui/activity";
const QUEUE: &str = "/agent/42/machine/ui/queue";
const REQUEST: &str = "/agent/42/requests/r1/status";

fn history() -> Value {
    json!({
        "coverage":"complete", "current_rollout_id":"root", "active_project_cwd":"/",
        "entries":[{"rollout_id":"prev", "file_name":"archive.jsonl", "project_cwd":"/",
            "live":false, "goal_snippet":"Private preview", "updated_at":"2026-12-25T12:00:00Z",
            "last_status":"completed", "turn_count":2, "has_pending_checkpoint":false,
            "has_unknown_effects":false, "corrupt_lines":0}],
        "diagnostics":[]
    })
}

async fn put(shell: &Shell, path: &str, value: Value) {
    shell
        .write(path, &serde_json::to_vec(&value).unwrap())
        .await
        .unwrap();
}

async fn fixture(child: bool) -> Shell {
    let fs = Arc::new(MemFs::writable());
    let mut tree = vec![
        (0, 10, "proc", Dir),
        (10, 11, "host", Dir),
        (11, 12, "boot_id", File),
        (0, 20, "mnt", Dir),
        (20, 21, "service-manager", Dir),
        (21, 22, "units", Dir),
        (22, 23, "root-agent", Dir),
        (23, 24, "pid", File),
        (0, 30, "agent", Dir),
        (30, 31, "history", Dir),
        (31, 32, "catalog", File),
        (31, 33, "ctl", File),
        (30, 40, "42", Dir),
        (40, 41, "machine", Dir),
        (41, 42, "ui", Dir),
        (42, 43, "activity", File),
        (42, 44, "queue", File),
        (40, 45, "children", Dir),
        (40, 46, "requests", Dir),
        (46, 47, "clone", File),
        (46, 48, "events", File),
        (46, 49, "r1", Dir),
        (49, 50, "status", File),
        (30, 60, "43", Dir),
        (60, 61, "machine", Dir),
        (61, 62, "ui", Dir),
        (62, 63, "activity", File),
    ];
    if child {
        tree.push((45, 64, "77", Dir));
    }
    for &(parent, id, name, kind) in &tree {
        fs.create(Fid::new(parent), Fid::new(id), name, kind)
            .await
            .unwrap();
    }
    for (_, id, _, _) in tree {
        fs.clunk(Fid::new(id)).await.unwrap();
    }
    let shell = Shell::new(InProcessTransport::new(fs));
    shell.write(BOOT, b"boot-1").await.unwrap();
    shell.write(ROOT_PID, b"42").await.unwrap();
    shell.write(REQUEST, b"answered").await.unwrap();
    for path in [ACTIVITY, "/agent/43/machine/ui/activity"] {
        put(&shell, path, json!(UiActivitySnapshot::idle())).await;
    }
    put(
        &shell,
        QUEUE,
        json!(UiQueueSnapshot {
            known: true,
            revision: 1,
            ..Default::default()
        }),
    )
    .await;
    put(&shell, CATALOG, history()).await;
    shell
}

#[tokio::test]
async fn read_scopes_bounds_and_redacts_debug_without_writing() {
    let shell = fixture(false).await;
    let mut raw = history();
    raw["entries"][0]["goal_snippet"] = json!("Private\n".repeat(80));
    raw["diagnostics"] = json!([{"file_name":"local.jsonl","message":"private diagnostic"}]);
    put(&shell, CATALOG, raw.clone()).await;
    let catalog = read_history(&shell).await.unwrap();
    assert_eq!(catalog.entries[0].goal_snippet.chars().count(), 140);
    assert!(!catalog.entries[0].goal_snippet.contains('\n'));
    let debug = format!("{catalog:?} {:?}", catalog.entries);
    for private in ["Private", "diagnostic", "jsonl", "boot-1"] {
        assert!(!debug.contains(private));
    }

    raw["entries"][0]["project_cwd"] = json!("/other");
    put(&shell, CATALOG, raw).await;
    let other = read_history(&shell).await.unwrap();
    assert_eq!(other.coverage, HistoryCoverage::Partial);
    assert!(other.entries.is_empty());
    shell
        .write(CATALOG, &vec![b' '; 128 * 1024 + 1])
        .await
        .unwrap();
    assert!(read_history(&shell).await.is_err());
    assert!(shell.cat(CONTROL).await.unwrap().is_empty());
}

#[tokio::test]
async fn resume_requires_an_unambiguous_inactive_row_and_complete_coverage() {
    let shell = fixture(false).await;
    let mut catalog = read_history(&shell).await.unwrap();
    assert!(catalog.can_resume("prev"));
    for invalid in ["", "prev\nfresh", "root", "archive", "unknown"] {
        assert!(!catalog.can_resume(invalid));
    }
    for coverage in [
        HistoryCoverage::Partial,
        HistoryCoverage::Unknown,
        HistoryCoverage::Disabled,
        HistoryCoverage::Unavailable,
    ] {
        catalog.coverage = coverage;
        assert!(!catalog.can_resume("prev"));
    }
    catalog.coverage = HistoryCoverage::Complete;
    catalog.current_rollout_id = Some("prev".into());
    assert!(!catalog.can_resume("prev"));
    catalog.current_rollout_id = Some("root".into());
    for live in [None, Some(true)] {
        catalog.entries[0].live = live;
        assert!(!catalog.can_resume("prev"));
    }
    catalog.entries[0].live = Some(false);
    catalog.entries[0].corrupt_lines = 1;
    assert!(!catalog.can_resume("prev"));
    catalog.entries[0].corrupt_lines = 0;
    catalog.entries[0].has_pending_checkpoint = true;
    assert!(!catalog.can_resume("prev"));
    catalog.entries[0].has_pending_checkpoint = false;
    catalog.entries[0].has_unknown_effects = true;
    assert!(!catalog.can_resume("prev"));
    catalog.entries[0].has_unknown_effects = false;
    let mut alias = catalog.entries[0].clone();
    alias.rollout_id = "other".into();
    alias.file_name = Some("prev.jsonl".into());
    catalog.entries.push(alias);
    assert!(!catalog.can_resume("prev"));
    assert!(shell.cat(CONTROL).await.unwrap().is_empty());
}

#[tokio::test]
async fn identity_or_target_changes_abort_the_confirmed_switch() {
    let shell = fixture(false).await;
    let catalog = read_history(&shell).await.unwrap();
    for (path, changed, original) in [(BOOT, "boot-2", "boot-1"), (ROOT_PID, "43", "42")] {
        shell.write(path, changed.as_bytes()).await.unwrap();
        assert!(resume_confirmed(&shell, &catalog, "prev").await.is_err());
        shell.write(path, original.as_bytes()).await.unwrap();
    }
    for (pointer, value) in [
        ("/entries/0/live", json!(true)),
        ("/entries/0/turn_count", json!(3)),
        ("/current_rollout_id", json!("another")),
        ("/coverage", json!("partial")),
    ] {
        let mut changed = history();
        *changed.pointer_mut(pointer).unwrap() = value;
        put(&shell, CATALOG, changed).await;
        assert!(resume_confirmed(&shell, &catalog, "prev").await.is_err());
    }
    assert!(shell.cat(CONTROL).await.unwrap().is_empty());
}

#[tokio::test]
async fn never_replace_busy_or_unknown_root() {
    for (path, value) in [
        (ACTIVITY, json!(UiActivitySnapshot::running(4))),
        (ACTIVITY, json!(UiActivitySnapshot::paused(None))),
        (QUEUE, json!(UiQueueSnapshot::default())),
        (
            QUEUE,
            json!(UiQueueSnapshot {
                known: true,
                revision: 1,
                pending_submission_ids: vec!["p".into()],
                ..Default::default()
            }),
        ),
        (REQUEST, Value::Null),
        ("child", Value::Null),
    ] {
        let shell = fixture(path == "child").await;
        match path {
            "child" => (),
            REQUEST => shell.write(path, b"pending").await.unwrap(),
            _ => put(&shell, path, value).await,
        }
        let catalog = read_history(&shell).await.unwrap();
        assert!(resume_confirmed(&shell, &catalog, "prev").await.is_err());
        assert!(shell.cat(CONTROL).await.unwrap().is_empty());
    }
}

async fn selected(shell: &Shell) {
    let mut next = history();
    next["current_rollout_id"] = json!("restored");
    next["resumed_from_rollout_id"] = json!("prev");
    let mut row = next["entries"][0].clone();
    row["live"] = json!(true);
    row["rollout_id"] = json!("restored");
    row["file_name"] = json!("new.jsonl");
    next["entries"].as_array_mut().unwrap().push(row);
    put(shell, CATALOG, next).await;
}

#[tokio::test(start_paused = true)]
async fn ack_alone_is_unconfirmed_and_late_verification_only_reads() {
    let shell = fixture(false).await;
    let catalog = read_history(&shell).await.unwrap();
    assert_eq!(
        resume_confirmed(&shell, &catalog, "prev").await.unwrap(),
        ResumeOutcome::Unconfirmed
    );
    assert_eq!(shell.cat(CONTROL).await.unwrap(), b"resume prev");
    shell.write(CONTROL, b"untouched").await.unwrap();
    selected(&shell).await;
    assert!(!verify_resume(&shell, &catalog, "prev").await.unwrap());
    shell.write(ROOT_PID, b"43").await.unwrap();
    shell.write(BOOT, b"boot-2").await.unwrap();
    assert!(!verify_resume(&shell, &catalog, "prev").await.unwrap());
    shell.write(BOOT, b"boot-1").await.unwrap();
    assert!(verify_resume(&shell, &catalog, "prev").await.unwrap());
    assert_eq!(shell.cat(CONTROL).await.unwrap(), b"untouched");
}

#[tokio::test(start_paused = true)]
async fn observes_new_process_and_matching_live_rollout_after_explicit_confirm() {
    let shell = fixture(false).await;
    let catalog = read_history(&shell).await.unwrap();
    let (outcome, ()) = tokio::join!(resume_confirmed(&shell, &catalog, "prev"), async {
        sleep(Duration::from_millis(200)).await;
        assert_eq!(shell.cat(CONTROL).await.unwrap(), b"resume prev");
        shell.write(ROOT_PID, b"43").await.unwrap();
        assert!(!verify_resume(&shell, &catalog, "prev").await.unwrap());
        selected(&shell).await;
    });
    assert_eq!(
        outcome.unwrap(),
        ResumeOutcome::Confirmed {
            boot_id: "boot-1".into(),
            pid: 43
        }
    );
}

#[tokio::test]
async fn matching_snippets_and_new_pid_do_not_prove_the_source_on_legacy_hosts() {
    let shell = fixture(false).await;
    let catalog = read_history(&shell).await.unwrap();
    shell.write(ROOT_PID, b"43").await.unwrap();
    selected(&shell).await;
    let next: Value = serde_json::from_slice(&shell.cat(CATALOG).await.unwrap()).unwrap();
    for (pointer, value) in [
        ("/resumed_from_rollout_id", Value::Null),
        ("/resumed_from_rollout_id", json!("other")),
        ("/entries/0/file_name", json!("different.jsonl")),
        ("/coverage", json!("partial")),
    ] {
        let mut changed = next.clone();
        *changed.pointer_mut(pointer).unwrap() = value;
        put(&shell, CATALOG, changed).await;
        assert_eq!(
            observe_resume(&shell, &catalog, "prev").await.unwrap(),
            ResumeOutcome::RootChanged
        );
        assert!(!verify_resume(&shell, &catalog, "prev").await.unwrap());
    }
}

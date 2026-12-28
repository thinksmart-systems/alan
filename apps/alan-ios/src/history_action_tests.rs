//! Exercise the actual mobile history action loop with an attached aP namespace.
use super::*;
use crate::controller::history::{HistoryAction as Action, HistoryPanel as Panel};
use crate::platform_ios::AppLifecycleEvent;
use alan_agent_protocol::{UiActivitySnapshot, UiQueueSnapshot};
use serde_json::json;

const CATALOG: &str = "/agent/history/catalog";
const CONTROL: &str = "/agent/history/ctl";
const ROOT: &str = "/mnt/service-manager/units/root-agent/pid";

fn catalog() -> serde_json::Value {
    json!({"coverage":"complete", "active_project_cwd":"/", "current_rollout_id":"present",
        "entries":[{"rollout_id":"earlier","file_name":"a.jsonl","live":false,"project_cwd":"/",
        "turn_count":1,"goal_snippet":"Review draft","updated_at":"2026-12-20","last_status":"complete",
        "has_pending_checkpoint":false,"has_unknown_effects":false,"corrupt_lines":0}]})
}

async fn fixture() -> (AlanIosController, Shell) {
    let fs = build_agent_memfs(false).await;
    for (id, path) in [
        (61, "agent"),
        (62, "agent/100"),
        (63, "agent/100/machine/ui"),
    ] {
        let names = path.split('/').map(str::to_owned).collect::<Vec<_>>();
        fs.walk(Fid::ROOT, Fid::new(id), &names).await.unwrap();
    }
    use FileKind::{Dir, File};
    for (parent, id, name, kind) in [
        (0, 64, "proc", Dir),
        (64, 65, "host", Dir),
        (65, 66, "boot_id", File),
        (61, 67, "history", Dir),
        (67, 68, "catalog", File),
        (67, 69, "ctl", File),
        (62, 70, "children", Dir),
        (63, 71, "activity", File),
        (63, 72, "queue", File),
        (61, 73, "101", Dir),
        (73, 74, "machine", Dir),
        (74, 75, "ui", Dir),
        (75, 76, "activity", File),
        (74, 77, "status", File),
        (73, 78, "io", Dir),
        (78, 79, "output", File),
        (73, 80, "requests", Dir),
        (74, 81, "tape", File),
        (61, 82, "102", Dir),
        (82, 83, "machine", Dir),
        (83, 84, "identity", File),
        (83, 85, "status", File),
        (82, 86, "io", Dir),
        (86, 87, "output", File),
        (82, 88, "requests", Dir),
        (75, 89, "continuity", File),
        (73, 90, "actions", Dir),
        (90, 91, "a5", Dir),
        (91, 92, "status", File),
        (91, 93, "result", File),
    ] {
        fs.create(Fid::new(parent), Fid::new(id), name, kind)
            .await
            .unwrap();
    }
    for id in 61..=93 {
        fs.clunk(Fid::new(id)).await.unwrap();
    }
    let sh = Shell::new(InProcessTransport::new(fs.clone()));
    sh.write("/proc/host/boot_id", b"boot").await.unwrap();
    sh.write(
        "/agent/102/machine/identity",
        br#"{"version":1,"stream_name":"Review"}"#,
    )
    .await
    .unwrap();
    sh.write("/agent/102/machine/status", br#"{"state":"idle"}"#)
        .await
        .unwrap();
    sh.write(CATALOG, &serde_json::to_vec(&catalog()).unwrap())
        .await
        .unwrap();
    for pid in [100, 101] {
        sh.write(
            &format!("/agent/{pid}/machine/ui/activity"),
            &serde_json::to_vec(&UiActivitySnapshot::idle()).unwrap(),
        )
        .await
        .unwrap();
    }
    sh.write("/agent/101/machine/status", br#"{"state":"idle"}"#)
        .await
        .unwrap();
    sh.write(
        "/agent/100/machine/ui/queue",
        &serde_json::to_vec(&UiQueueSnapshot {
            known: true,
            revision: 2,
            ..Default::default()
        })
        .unwrap(),
    )
    .await
    .unwrap();
    let mut c = AlanIosController::new(
        Arc::new(HostStubPlatform::default()),
        Arc::new(TestConnector {
            fs,
            disconnects: Arc::default(),
        }),
        "Phone",
        None,
    );
    c.set_paired_host(sample_paired_host());
    c.connect_or_reattach().await.unwrap();
    (c, sh)
}

async fn act(c: &mut AlanIosController, a: Action) -> Panel {
    c.handle_action(UiAction::History(a)).await.history
}

async fn select(c: &mut AlanIosController) {
    assert!(matches!(act(c, Action::Open).await, Panel::Browse(_)));
    assert!(matches!(
        act(c, Action::Choose("earlier".into())).await,
        Panel::Confirm(..)
    ));
}

fn confirm() -> Action {
    Action::Confirm("earlier".into())
}

#[tokio::test(start_paused = true)]
async fn cancel_background_and_unfinished_drafts_prevent_switches() {
    let (mut c, sh) = fixture().await;
    select(&mut c).await;
    assert!(matches!(
        act(&mut c, Action::Cancel).await,
        Panel::Browse(_)
    ));
    act(&mut c, confirm()).await;
    select(&mut c).await;
    c.handle_lifecycle(AppLifecycleEvent::DidEnterBackground)
        .await
        .unwrap();
    c.handle_lifecycle(AppLifecycleEvent::WillEnterForeground)
        .await
        .unwrap();
    act(&mut c, confirm()).await;
    select(&mut c).await;
    c.handle_action(UiAction::UpdateCaptureDraft("private draft".into()))
        .await;
    assert!(matches!(act(&mut c, confirm()).await, Panel::Problem(_)));
    assert_eq!(c.ui_state().capture_draft, "private draft");
    assert!(sh.cat(CONTROL).await.unwrap().is_empty());
}

async fn publish_replacement(sh: &Shell) {
    let mut catalog = catalog();
    let mut current = catalog["entries"][0].clone();
    current["live"] = json!(true);
    current["rollout_id"] = json!("new-copy");
    current["file_name"] = json!("copy.jsonl");
    catalog["entries"].as_array_mut().unwrap().push(current);
    catalog["current_rollout_id"] = json!("new-copy");
    catalog["resumed_from_rollout_id"] = json!("earlier");
    sh.write(ROOT, b"101").await.unwrap();
    sh.write(CATALOG, &serde_json::to_vec(&catalog).unwrap())
        .await
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn delayed_check_keeps_a_newer_workstream_draft_on_its_original_target() {
    let (mut c, sh) = fixture().await;
    select(&mut c).await;
    assert!(matches!(act(&mut c, confirm()).await, Panel::Pending(..)));
    act(&mut c, Action::Close).await;
    publish_replacement(&sh).await;
    c.poll_refresh_once().await.unwrap();
    let target = "/agent/102";
    c.handle_action(UiAction::SelectCaptureTarget(target.into()))
        .await;
    c.set_capture_draft("for Review only");
    assert_eq!(c.selected_capture_agent(), Some(target));
    assert_eq!(act(&mut c, Action::Open).await, Panel::Restored);
    assert_eq!(c.selected_capture_agent(), Some(target));
    assert_eq!(c.ui_state().capture_draft, "for Review only");
}

#[tokio::test(start_paused = true)]
async fn a_second_root_change_before_refresh_invalidates_the_receipt() {
    let (mut c, sh) = fixture().await;
    let catalog = crate::history::read_history(&sh).await.unwrap();
    publish_replacement(&sh).await;
    let receipt = crate::history::observe_resume(&sh, &catalog, "earlier")
        .await
        .unwrap();
    assert!(matches!(
        receipt,
        crate::history::ResumeOutcome::Confirmed { pid: 101, .. }
    ));
    sh.write(ROOT, b"102").await.unwrap();
    assert!(matches!(
        c.finish_history_switch(receipt).await,
        Panel::Problem(_)
    ));
    assert_eq!(c.selected_capture_agent(), Some("/agent/102"));
    assert!(sh.cat(CONTROL).await.unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn delayed_switch_is_checked_without_resending_and_disconnect_forgets_history() {
    let (mut c, sh) = fixture().await;
    select(&mut c).await;
    assert!(matches!(act(&mut c, confirm()).await, Panel::Pending(..)));
    assert_eq!(sh.cat(CONTROL).await.unwrap(), b"resume earlier");
    sh.write(CONTROL, b"untouched").await.unwrap();
    act(&mut c, confirm()).await;
    act(&mut c, Action::Close).await;
    assert!(matches!(
        act(&mut c, Action::Open).await,
        Panel::Pending(..)
    ));
    publish_replacement(&sh).await;
    assert_eq!(act(&mut c, Action::Open).await, Panel::Restored);
    assert_eq!(
        c.ui_state().selected_capture_agent.as_deref(),
        Some("/agent/101")
    );
    assert_eq!(sh.cat(CONTROL).await.unwrap(), b"untouched");
    act(&mut c, Action::Open).await;
    assert_eq!(
        c.handle_action(UiAction::DisconnectHost).await.history,
        Panel::default()
    );
}

#[tokio::test]
async fn recent_messages_follow_the_selected_process_without_changing_local_receipts() {
    let (mut c, sh) = fixture().await;
    let before = c.ui_state();
    let path = "/agent/101/machine/tape";
    let selected = Some("/agent/101".to_owned());
    sh.write(
        path,
        br#"{"kind":"message","role":"user","content":"from desktop"}
{"kind":"message","role":"assistant","content":"first reply"}"#,
    )
    .await
    .unwrap();
    let Panel::Messages(messages) = act(&mut c, Action::Recent(selected.clone())).await else {
        panic!("workstation conversation missing");
    };
    assert_eq!(
        messages.lines,
        vec![
            ("Input", "from desktop".into()),
            ("Assistant", "first reply".into())
        ]
    );
    assert!(!format!("{messages:?}").contains("desktop"));
    sh.write(
        path,
        br#"{"kind":"message","role":"assistant","content":"later reply"}"#,
    )
    .await
    .unwrap();
    let Panel::Messages(messages) = act(&mut c, Action::Recent(selected.clone())).await else {
        panic!("refresh failed");
    };
    assert_eq!(messages.lines, vec![("Assistant", "later reply".into())]);
    assert_eq!(c.ui_state().tape_by_agent, before.tape_by_agent);
    assert_eq!(
        c.ui_state().selected_capture_agent,
        before.selected_capture_agent
    );
    assert!(sh.cat(CONTROL).await.unwrap().is_empty());
    sh.write(ROOT, b"101").await.unwrap();
    assert!(matches!(
        act(&mut c, Action::Recent(selected)).await,
        Panel::Problem(_)
    ));
    c.refresh().await.unwrap();
    assert!(matches!(act(&mut c,Action::Recent(None)).await,Panel::Messages(v) if v.root));
    sh.write(ROOT, b"100").await.unwrap();
    c.refresh().await.unwrap();
    assert!(matches!(c.ui_state().history, Panel::Problem(_)));
}

#[tokio::test]
async fn evidence_is_read_only_and_invalidated_on_reused_pid_or_changed_authority() {
    let (mut c, sh) = fixture().await;
    let path = "/agent/101/machine/ui/continuity";
    let mut doc = json!({"version":1,"runtime":{"boot_id":"boot","pid":101,"mounts":1,
        "backend":"local","recovered":true,"scope":"bound-project","recording":"one"},
        "stream":"Review","activity":"idle","completed":1,"failed":0,"unresolved":0,
        "uncertain":1,"last_action":5,"last_tool":"read_file","has_work":true,
        "observed_at":1,"pending":[],"artifacts":"changed_after_pass"});
    sh.write(path, doc.to_string().as_bytes()).await.unwrap();
    sh.write("/agent/101/actions/a5/status", b"completed")
        .await
        .unwrap();
    sh.write("/agent/101/actions/a5/result", b"private tool details")
        .await
        .unwrap();
    sh.write(
        "/agent/101/machine/tape",
        br#"{"kind":"message","role":"assistant","content":"I verified everything"}"#,
    )
    .await
    .unwrap();
    let ctl = sh.cat(CONTROL).await.unwrap();
    let snap = c.refresh().await.unwrap();
    let (obs, _) = snap
        .workstreams
        .iter()
        .find(|ws| ws.pid == 101)
        .unwrap()
        .continuity
        .clone()
        .unwrap();
    let inspect = Action::Evidence("/agent/101".into(), Arc::new(obs));
    let Panel::Messages(view) = act(&mut c, inspect.clone()).await else {
        panic!("missing receipt")
    };
    let proof = &view.evidence.as_ref().unwrap().1;
    assert!(
        proof.contains("Action completed")
            && proof.contains("Artifacts changed")
            && proof.contains("Unconfirmed")
    );
    assert!(!proof.contains("private tool details"));
    assert_eq!(
        view.lines,
        vec![("Assistant", "I verified everything".to_owned())]
    );
    sh.write("/proc/host/boot_id", b"next").await.unwrap();
    assert!(matches!(
        act(&mut c, inspect.clone()).await,
        Panel::Problem(_)
    ));
    sh.write("/proc/host/boot_id", b"boot").await.unwrap();
    doc["runtime"]["mounts"] = json!(0);
    sh.write(path, doc.to_string().as_bytes()).await.unwrap();
    assert!(matches!(act(&mut c, inspect).await, Panel::Problem(_)));
    assert_eq!(sh.cat(CONTROL).await.unwrap(), ctl);
}

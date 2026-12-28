use super::*;
use crate::runtime::project_workstreams::bind_project_dir;
use serde_json::json;
use tempfile::TempDir;

#[tokio::test]
async fn only_the_recorders_own_child_run_can_select_a_checkpoint() {
    let dir = TempDir::new().unwrap();
    let id = uuid::Uuid::new_v4();
    let other = uuid::Uuid::new_v4();
    let entry = |stamp, id| dir.path().join(format!("rollout-{stamp}-{id}.jsonl"));
    let meta = |stamp: &str, id| {
        json!({
            "type":"agent_machine_meta", "process_path":"/proc/9", "rollout_id":id,
            "started_at":stamp,"cwd":"/","model":"test"
        })
        .to_string()
    };
    let own = entry("first", id);
    std::fs::write(&own, meta("2026", id)).unwrap();
    std::fs::write(entry("later", other), meta("2099", other)).unwrap();
    let mut result = ChildRuntimeResult::cancelled_before_launch();
    result.process_path = "/proc/9".into();
    result.child_run_id = Some("run".into());
    let mut run = crate::runtime::ChildRunRecord::new(
        "run".into(),
        "/proc/8".into(),
        "/proc/9".into(),
        None,
        None,
    );
    result.child_run = Some(run.clone());
    let base = Some(dir.path());
    assert_eq!(resolve_child_rollout(base, &result).await, None);
    run.rollout_id = Some(id);
    result.child_run = Some(run);
    assert_eq!(
        resolve_child_rollout(base, &result).await,
        Some(own.clone())
    );
    result.child_run_id = Some("different".into());
    assert_eq!(resolve_child_rollout(base, &result).await, None);
    result.child_run_id = Some("run".into());
    std::fs::write(&own, meta("2026", other)).unwrap();
    assert_eq!(resolve_child_rollout(base, &result).await, None);
    std::fs::write(&own, meta("2026", id).replace("/proc/9", "/proc/7")).unwrap();
    assert_eq!(resolve_child_rollout(base, &result).await, None);
    std::fs::write(&own, meta("2026", id)).unwrap();
    std::fs::write(entry("duplicate", id), meta("2026", id)).unwrap();
    assert_eq!(resolve_child_rollout(base, &result).await, None);
}

#[tokio::test]
async fn an_attempt_without_a_recorder_does_not_claim_its_predecessors_checkpoint() {
    let dir = TempDir::new().unwrap();
    let projects_root = dir.path().join("projects");
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let binding = bind_project_dir(&projects_root, &repo, None).unwrap();
    let store = ProjectWorkstreamStoreRef {
        projects_root,
        project_key: binding.project_key,
        grant_ref: None,
    };
    let mut previous = WorkstreamRecord::new("docs", "Write", WorkstreamPersistence::Persistent);
    previous.rollout_ref = Some("previous".into());
    previous.last_checkpoint_ref = previous.rollout_ref.clone();
    upsert_workstream(&store.projects_root, &store.project_key, previous).unwrap();
    let tracked = TrackedWorkstream {
        memory: None,
        name: "docs".into(),
        persistence: WorkstreamPersistence::Persistent,
        store: store.clone(),
        lease: None,
    };
    let mut attempt = ChildRuntimeResult::cancelled_before_launch();
    attempt.process_path = "/proc/9".into();
    let receipt = finalize_tracked_workstream(Some(&tracked), Some(dir.path()), &attempt, None)
        .await
        .unwrap();
    assert!(receipt.last_checkpoint_ref.is_none() && receipt.rollout_ref.is_none());
    let saved = load_workstream_record(&store.projects_root, &store.project_key, "docs")
        .unwrap()
        .unwrap();
    assert_eq!(saved.last_checkpoint_ref.as_deref(), Some("previous"));
    assert_eq!(saved.rollout_ref, saved.last_checkpoint_ref);
}

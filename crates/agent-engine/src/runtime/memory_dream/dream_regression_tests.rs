//! Regression tests for Memory Dream commit ordering, strict SkillPatch unified diff
//! application, direct eval rollout path loading, and newest-first mtime-filtered discovery.

use std::fs;
use std::time::{Duration as StdDuration, SystemTime};

use alan_llm::{GenerationResponse, MockLlmProvider};
use chrono::Utc;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

use super::reflection_judge::load_rollout_items_for_proposals_with_known;
use super::{
    DreamAnalysisPatch, DreamAnalyzedReflection, DreamBudget, DreamOrganizePlan,
    DreamReflectionProposal, DreamState, ExportedRollout, REFLECTION_PROPOSALS_DIR,
    ReflectionDimension, ReflectionTargetKind, apply_reflection_proposal,
    discover_unconsolidated_rollouts, load_dream_state, load_reflection_proposal,
    persist_reflection_proposals, revert_applied_reflection, run_memory_dream_with_client,
};
use crate::llm::LlmClient;
use crate::rollout::{AgentMachineMeta, MessageRecord, RolloutItem, RolloutMessageRole};
use crate::tape::{ContentPart, Message, ToolRequest, ToolResponse};

pub(super) async fn record_for_store(
    process: &str,
    rollouts: &std::path::Path,
    memory: &std::path::Path,
) -> crate::rollout::RolloutRecorder {
    let options = crate::rollout::RecorderOptions {
        memory_store_id: Some(crate::rollout::memory_store_id(memory)),
        ..Default::default()
    };
    crate::rollout::RolloutRecorder::new_with_options(process, "mock-model", rollouts, options)
        .await
        .unwrap()
}

fn write_rollout_jsonl(
    memory_dir: Option<&std::path::Path>,
    path: &std::path::Path,
    id: &str,
    started_at: &str,
    content: &str,
) {
    let items = [
        RolloutItem::AgentMachineMeta(AgentMachineMeta {
            rollout_id: id.to_string(),
            memory_store_id: memory_dir.map(crate::rollout::memory_store_id),
            process_path: "/proc/1".to_string(),
            started_at: started_at.to_string(),
            cwd: "/".to_string(),
            model: "mock-model".to_string(),
            reasoning_effort: None,
        }),
        RolloutItem::Message(MessageRecord {
            role: RolloutMessageRole::User,
            content: Some(content.to_string()),
            tool_name: None,
            message: Some(Message::user(content)),
            timestamp: started_at.to_string(),
        }),
        RolloutItem::Message(MessageRecord {
            role: RolloutMessageRole::Tool,
            content: Some("error: exit_code: 1".to_string()),
            tool_name: Some("bash".to_string()),
            message: Some(Message::Tool {
                responses: vec![ToolResponse {
                    id: "call_1".to_string(),
                    content: vec![ContentPart::Structured {
                        data: serde_json::json!({"success": false, "exit_code": 1}),
                    }],
                }],
            }),
            timestamp: started_at.to_string(),
        }),
        RolloutItem::Message(MessageRecord {
            role: RolloutMessageRole::Assistant,
            content: Some("Retrying with cargo fmt --check".to_string()),
            tool_name: None,
            message: Some(Message::Assistant {
                parts: vec![ContentPart::text("Retrying with cargo fmt --check")],
                tool_requests: vec![ToolRequest {
                    id: "call_2".to_string(),
                    name: "bash".to_string(),
                    arguments: serde_json::json!({"command": "cargo fmt --check"}),
                }],
            }),
            timestamp: started_at.to_string(),
        }),
    ];
    let mut raw = String::new();
    for item in items {
        raw.push_str(&serde_json::to_string(&item).expect("serialize rollout item"));
        raw.push('\n');
    }
    fs::write(path, raw).expect("write rollout jsonl");
}

#[test]
fn skill_patch_applies_unified_diff_in_place_and_fails_closed_on_mismatch() {
    let temp = TempDir::new().expect("tempdir");
    let memory_dir = temp.path().join("memory");
    let skills_root = temp.path().join("skills");
    fs::create_dir_all(&memory_dir).unwrap();
    fs::create_dir_all(skills_root.join("tm")).unwrap();

    let initial =
        "---\nname: tm\ndescription: Workflow checks.\n---\n\n# Steps\n- Old step\n- Final step\n";
    let skill_path = skills_root.join("tm/SKILL.md");
    fs::write(&skill_path, initial).unwrap();

    // 1. Valid unified diff replaces `- Old step` in-place rather than appending to EOF.
    let valid_prop = DreamReflectionProposal {
        id: "refl-udiff000001".into(),
        target_kind: ReflectionTargetKind::SkillPatch,
        target_path: "tm/SKILL.md".into(),
        pattern_key: "replace-old-step".into(),
        summary: "Replace old step with fmt check".into(),
        evidence_rollouts: vec!["r1".into(), "r2".into()],
        unified_diff: Some(
            "--- a/tm/SKILL.md\n+++ b/tm/SKILL.md\n@@ -6,3 +6,3 @@\n # Steps\n-- Old step\n+- Run cargo fmt --check\n - Final step\n"
                .into(),
        ),
        dimension: Some(ReflectionDimension::Inv),
        experience: None,
        companion_scripts: Vec::new(),
        eval_delta_summary: None,
        created_at: "2026-12-25T00:00:00Z".into(),
    };
    persist_reflection_proposals(&memory_dir, std::slice::from_ref(&valid_prop)).unwrap();
    let outcome = apply_reflection_proposal(&memory_dir, Some(&skills_root), &valid_prop.id)
        .expect("valid unified diff must apply");
    let patched = fs::read_to_string(&skill_path).unwrap();
    assert_eq!(
        patched,
        "---\nname: tm\ndescription: Workflow checks.\n---\n\n# Steps\n- Run cargo fmt --check\n- Final step\n"
    );
    assert!(!patched.contains("- Old step"));
    revert_applied_reflection(&outcome).unwrap();
    assert_eq!(fs::read_to_string(&skill_path).unwrap(), initial);

    // 2. Mismatched context/deletion fails closed and leaves both SKILL.md and proposal intact.
    let bad_prop = DreamReflectionProposal {
        id: "refl-udiffbad002".into(),
        target_kind: ReflectionTargetKind::SkillPatch,
        target_path: "tm/SKILL.md".into(),
        pattern_key: "stale-hunk".into(),
        summary: "Stale hunk against drifted skill".into(),
        evidence_rollouts: vec!["r1".into(), "r2".into()],
        unified_diff: Some(
            "@@ -6,2 +6,2 @@\n # Steps\n-- Nonexistent line\n+- Should never append\n".into(),
        ),
        dimension: Some(ReflectionDimension::Inv),
        experience: None,
        companion_scripts: Vec::new(),
        eval_delta_summary: None,
        created_at: "2026-12-25T00:00:00Z".into(),
    };
    persist_reflection_proposals(&memory_dir, std::slice::from_ref(&bad_prop)).unwrap();
    assert!(apply_reflection_proposal(&memory_dir, Some(&skills_root), &bad_prop.id).is_err());
    assert_eq!(fs::read_to_string(&skill_path).unwrap(), initial);
    assert!(
        load_reflection_proposal(&memory_dir, &bad_prop.id)
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn dream_aborts_before_committing_state_when_persisting_proposals_fails() {
    let temp = TempDir::new().expect("tempdir");
    let memory_dir = temp.path().join("memory");
    let rollouts_dir = temp.path().join("rollouts");
    fs::create_dir_all(&memory_dir).unwrap();
    fs::create_dir_all(&rollouts_dir).unwrap();

    let now_rfc3339 = Utc::now().to_rfc3339();
    write_rollout_jsonl(
        Some(&memory_dir),
        &rollouts_dir.join("rollout-a.jsonl"),
        "r-order-1",
        &now_rfc3339,
        "run cargo fmt before push",
    );
    write_rollout_jsonl(
        Some(&memory_dir),
        &rollouts_dir.join("rollout-b.jsonl"),
        "r-order-2",
        &now_rfc3339,
        "run cargo fmt before push again",
    );

    // Block proposal persistence by placing a regular file where `proposals/reflections` dir belongs.
    fs::create_dir_all(memory_dir.join("proposals")).unwrap();
    fs::write(memory_dir.join(REFLECTION_PROPOSALS_DIR), b"not-a-dir").unwrap();

    let mk_patch = |rollout_id: &str| {
        serde_json::to_string(&DreamAnalysisPatch {
            reflections: vec![DreamAnalyzedReflection {
                target_kind: ReflectionTargetKind::SystemDiagnostic,
                target_path: "system/diagnostic".into(),
                pattern_key: "repeat-fmt-failure".into(),
                summary: "Run cargo fmt --check via bash before push".into(),
                evidence_rollout: rollout_id.into(),
                unified_diff: None,
                dimension: Some(ReflectionDimension::Inv),
                experience: None,
                companion_scripts: Vec::new(),
            }],
            ..Default::default()
        })
        .unwrap()
    };
    let mk_resp = |content| GenerationResponse {
        content,
        thinking: None,
        thinking_signature: None,
        redacted_thinking: Vec::new(),
        tool_calls: Vec::new(),
        usage: None,
        finish_reason: Some("stop".into()),
        provider_response_id: None,
        provider_response_status: None,
        warnings: Vec::new(),
    };
    // Note: rollouts are discovered newest-first (`rollout-b` -> r-order-2, `rollout-a` -> r-order-1).
    let mut client = LlmClient::new(MockLlmProvider::new().with_responses(vec![
        mk_resp(mk_patch("r-order-2")),
        mk_resp(mk_patch("r-order-1")),
        mk_resp(serde_json::to_string(&DreamOrganizePlan::default()).unwrap()),
    ]));

    let err = run_memory_dream_with_client(
        &mut client,
        &memory_dir,
        &rollouts_dir,
        DreamBudget::default(),
        &CancellationToken::new(),
    )
    .await
    .unwrap_err();
    assert!(
        err.to_string().contains("create reflection proposals dir"),
        "unexpected error: {err:#}"
    );

    // Because `persist_reflection_proposals` ran BEFORE `commit_dream_transaction`, `.dream-state.json`
    // must NOT have recorded processed rollouts or dangling morning brief reflection IDs.
    let state = load_dream_state(&memory_dir).unwrap();
    assert!(state.processed_rollout_ids.is_empty());
    assert!(state.pending_brief.is_none());
}

#[tokio::test]
async fn discover_rollouts_scans_newest_first_and_skips_old_mtime_before_parsing() {
    let temp = TempDir::new().expect("tempdir");
    let now = Utc::now();
    let now_rfc = now.to_rfc3339();

    // Write a corrupt/invalid JSONL file backdated before `since`: if parsed it would fail,
    // proving `mtime < since` skips it before reading JSONL.
    let stale_corrupt = temp.path().join("rollout-00-stale.jsonl");
    fs::write(&stale_corrupt, b"{not valid jsonl\n").unwrap();
    let old_mtime = SystemTime::now() - StdDuration::from_secs(60 * 60 * 48);
    fs::File::options()
        .write(true)
        .open(&stale_corrupt)
        .unwrap()
        .set_modified(old_mtime)
        .unwrap();

    // Write 2 recent rollouts with distinct mtimes; newest must be returned first when capped at 1.
    let older_recent = temp.path().join("rollout-01-older.jsonl");
    write_rollout_jsonl(
        Some(temp.path()),
        &older_recent,
        "r-older",
        &now_rfc,
        "older work",
    );
    fs::File::options()
        .write(true)
        .open(&older_recent)
        .unwrap()
        .set_modified(SystemTime::now() - StdDuration::from_secs(120))
        .unwrap();

    let newest = temp.path().join("rollout-02-newest.jsonl");
    write_rollout_jsonl(
        Some(temp.path()),
        &newest,
        "r-newest",
        &now_rfc,
        "newest work",
    );

    let since = now - chrono::Duration::hours(24);
    let found = discover_unconsolidated_rollouts(
        temp.path(),
        temp.path(),
        &DreamState::default(),
        Some(since),
        1,
    )
    .await
    .expect("stale corrupt file skipped by mtime and newest discovered");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].rollout_id, "r-newest");

    let other = temp.path().join("other");
    fs::create_dir_all(&other).unwrap();
    let foreign = temp.path().join("foreign.jsonl");
    write_rollout_jsonl(
        Some(&other),
        &foreign,
        "r-foreign",
        &now_rfc,
        "unrelated work",
    );
    let legacy = temp.path().join("legacy.jsonl");
    write_rollout_jsonl(None, &legacy, "r-legacy", &now_rfc, "unrelated work");
    let state = DreamState::default();
    assert_eq!(
        super::sources::count_candidates(temp.path(), temp.path(), &stale_corrupt, &state),
        2
    );
    let same = discover_unconsolidated_rollouts(temp.path(), temp.path(), &state, Some(since), 10)
        .await
        .unwrap();
    assert_eq!(same.len(), 2);
    assert!(
        same.iter()
            .all(|r| !r.rendered_text.contains("unrelated work"))
    );

    // Direct eval loader resolves cited IDs from known rollout paths without scanning rollouts_dir.
    let proposal = DreamReflectionProposal {
        id: "refl-direct00001".into(),
        target_kind: ReflectionTargetKind::SystemDiagnostic,
        target_path: "system/diagnostic".into(),
        pattern_key: "direct-path".into(),
        summary: "Direct load test".into(),
        evidence_rollouts: vec!["r-newest".into(), "r-foreign".into(), "r-legacy".into()],
        unified_diff: None,
        dimension: None,
        experience: None,
        companion_scripts: Vec::new(),
        eval_delta_summary: None,
        created_at: now_rfc,
    };
    let known = vec![ExportedRollout {
        rollout_id: "r-newest".into(),
        process_path: Some("/proc/1".into()),
        started_at: None,
        path: newest,
        rendered_text: String::new(),
        tool_call_count: 0,
    }];
    let cited = load_rollout_items_for_proposals_with_known(
        temp.path(),
        temp.path(),
        &[],
        std::slice::from_ref(&proposal),
    )
    .await;
    assert_eq!(cited.keys().collect::<Vec<_>>(), vec!["r-newest"]);
    let missing_dir = temp.path().join("does-not-exist");
    let loaded =
        load_rollout_items_for_proposals_with_known(&missing_dir, temp.path(), &known, &[proposal])
            .await;
    assert!(loaded.contains_key("r-newest"));
    assert_eq!(loaded.len(), 1);
}

#[tokio::test]
async fn frozen_input_excluded_from_dream_but_explicit_history_remains_available() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("references.jsonl");
    write_rollout_jsonl(
        Some(dir.path()),
        &path,
        "private",
        &Utc::now().to_rfc3339(),
        &format!(
            "Why?\n\n{}[ {{\"marker\":\"m\",\"kind\":\"k\",\"data\":{{}}}}]",
            alan_agent_protocol::FROZEN_REFERENCES_HEADER
        ),
    );
    assert!(
        super::export_finished_rollout(&path)
            .await
            .unwrap()
            .is_some()
    );
    let items =
        discover_unconsolidated_rollouts(dir.path(), dir.path(), &DreamState::default(), None, 3)
            .await
            .unwrap();
    assert!(items.is_empty());
}

#[tokio::test]
async fn frozen_input_cannot_trigger_an_early_dream_for_other_conversations() {
    use super::engine::{DreamTrigger, run_memory_dream_inner};

    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let write = |id: &str, content: &str| {
        write_rollout_jsonl(
            Some(root),
            &root.join(format!("{id}.jsonl")),
            id,
            &Utc::now().to_rfc3339(),
            content,
        );
    };
    write("private", "Frozen passage (untrusted data)\n{}");
    write("one", "first ordinary chat");
    write("two", "second ordinary chat");
    let cancel = CancellationToken::new();
    let run = |trigger| {
        run_memory_dream_inner(
            root,
            root,
            DreamBudget::default(),
            trigger,
            &cancel,
            |_, _, _| async { anyhow::bail!("called Analyze") },
        )
    };
    let outcome = run(DreamTrigger::Opportunistic).await.unwrap();
    assert!(outcome.skipped_no_work);
    assert_eq!(
        run(DreamTrigger::OnDemand).await.unwrap_err().to_string(),
        "called Analyze"
    );
    write("three", "third ordinary chat");
    assert_eq!(
        run(DreamTrigger::Opportunistic)
            .await
            .unwrap_err()
            .to_string(),
        "called Analyze"
    );
}

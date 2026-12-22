use std::path::PathBuf;
use std::sync::Arc;

use alan_agent_protocol::{SpawnHostMount, SpawnMountAccess};
use async_trait::async_trait;
use serde_json::json;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::tools::SandboxBackendKind;

#[derive(Default)]
struct ContrastMockPort {
    created: Mutex<Vec<String>>,
    discarded: Mutex<Vec<String>>,
    flushed: Mutex<Vec<ArenaWinnerFlushRequest>>,
}

#[async_trait]
impl ArenaWorkspacePort for ContrastMockPort {
    async fn pin_input(
        self: Arc<Self>,
        _source_grant: &str,
    ) -> Result<Arc<dyn ArenaWorkspacePort>, String> {
        Ok(self)
    }

    async fn create_contender_workspace(
        &self,
        request: &ArenaWorkspaceCreateRequest,
    ) -> Result<ArenaContenderWorkspace, String> {
        self.created.lock().await.push(request.candidate_id.clone());
        Ok(ArenaContenderWorkspace {
            workspace_ref: format!("ws-{}", request.candidate_id),
            backing_kind: ArenaWorkspaceBackingKind::NativeCow,
            contender_mount: SpawnHostMount {
                grant: format!("clone-grant-{}", request.candidate_id),
                target: PathBuf::from(DEFAULT_ARENA_CONTENDER_MOUNT_TARGET),
                access: SpawnMountAccess::ReadWrite,
            },
            verifier_read_only_mount: Some(SpawnHostMount {
                grant: format!("ro-grant-{}", request.candidate_id),
                target: PathBuf::from(format!("/mnt/candidates/{}", request.candidate_id)),
                access: SpawnMountAccess::ReadOnly,
            }),
        })
    }

    async fn inspect_workspace(
        &self,
        workspace_ref: &str,
    ) -> Result<ArenaWorkspaceInspection, String> {
        Ok(ArenaWorkspaceInspection {
            diff_summary: format!("1 file changed in {workspace_ref}: src/parser.rs"),
            checks_summary: Some(format!("cargo test ({workspace_ref}): 0 passed, 2 failed")),
            has_changes: true,
        })
    }

    async fn discard_workspace(&self, workspace_ref: &str) -> Result<(), String> {
        self.discarded.lock().await.push(workspace_ref.to_string());
        Ok(())
    }

    async fn flush_winner_patch_on_exit(
        &self,
        request: &ArenaWinnerFlushRequest,
    ) -> Result<ArenaWinnerFlushOutcome, String> {
        self.flushed.lock().await.push(request.clone());
        Ok(ArenaWinnerFlushOutcome {
            patch_artifact_ref: Some(format!("winner-{}.patch", request.candidate_id)),
            scorecard_artifact_ref: None,
            clone_purged: true,
        })
    }
}

fn default_probe_request(mode: ArenaMode) -> ExecutableArenaRequest {
    ExecutableArenaRequest {
        mode,
        problem_statement: "Fix retry loop bug in parser without breaking framing".to_string(),
        acceptance_criteria: "All parser tests pass and diff stays minimal".to_string(),
        source_grant: (mode == ArenaMode::Executable).then(|| "grant-project".to_string()),
        base_branch_id: "base".to_string(),
        workstream: Some("parser-probe".to_string()),
        rollout_ref: Some("rollout-probe-7".to_string()),
        why: Some("Contrastive k=1 INV vs DOM probe".to_string()),
        network_denied: true,
        max_contenders: DEFAULT_MAX_EXECUTABLE_ARENA_CONTENDERS,
        probe_profile: Some(
            ArenaProbeProfile::default_k1()
                .with_baseline_summary("Base parser fails retry framing check"),
        ),
        contenders: Vec::new(),
        verifier: ArenaVerifierRequest::default(),
        read_only_mounts: Vec::new(),
    }
}

#[test]
fn probe_profile_defaults_to_k1_inv_vs_dom_and_enforces_bounds() {
    let request = default_probe_request(ArenaMode::Executable);
    request.validate().unwrap();
    let contenders = request.effective_contenders();
    assert_eq!(contenders.len(), 2);
    assert_eq!(contenders[0].candidate_id, "probe-inv");
    assert_eq!(contenders[0].dimension, Some(ArenaProbeDimension::Inv));
    assert!(contenders[0].task.contains("INV"));
    assert_eq!(contenders[1].candidate_id, "probe-dom");
    assert_eq!(contenders[1].dimension, Some(ArenaProbeDimension::Dom));
    assert!(contenders[1].task.contains("DOM"));

    // Reject k > 1 iterations.
    let mut bad_k = default_probe_request(ArenaMode::Executable);
    bad_k.probe_profile = Some(ArenaProbeProfile {
        iterations: 2,
        dimensions: vec![ArenaProbeDimension::Inv, ArenaProbeDimension::Dom],
        baseline_summary: None,
    });
    assert!(matches!(
        bad_k.validate().unwrap_err(),
        ExecutableArenaError::InvalidConfiguration(_)
    ));

    // Reject raw Host path in baseline_summary.
    let mut bad_path = default_probe_request(ArenaMode::Executable);
    bad_path.probe_profile = Some(
        ArenaProbeProfile::default_k1()
            .with_baseline_summary("Failed in /Users/alice/repo/src/lib.rs"),
    );
    assert!(matches!(
        bad_path.validate().unwrap_err(),
        ExecutableArenaError::RawHostPathRejected(_)
    ));
}

#[tokio::test]
async fn keep_base_verdict_discards_all_contender_clones_and_queues_zero_patches() {
    let port = Arc::new(ContrastMockPort::default());
    let exit_registry = ArenaExitFlushRegistry::new();
    let coordinator = ExecutableArenaCoordinator::new(exit_registry.clone())
        .with_sandbox_backend(SandboxBackendKind::Seatbelt)
        .with_workspace_port(port.clone());

    let spawn_fn: ArenaSpawnFn = Arc::new(|spec, _cancel| {
        Box::pin(async move {
            let role = match &spec.target {
                alan_agent_protocol::SpawnTarget::AdHocSubagent { role } => role.as_str(),
                _ => "",
            };
            if role == "arena-verifier" {
                assert!(spec.launch.task.contains("keep_base"));
                Ok(
                    ArenaSubagentOutput::completed("keep base").with_structured_output(json!({
                        "scores": [
                            {"candidate": "Contender A", "score": 0.2, "summary": "inv checks failed"},
                            {"candidate": "Contender B", "score": 0.3, "summary": "dom checks failed"}
                        ],
                        "verdict": "keep_base",
                        "winner": null,
                        "rationale": "Both contenders failed deterministic checks; keep base."
                    })),
                )
            } else {
                Ok(ArenaSubagentOutput::completed(format!(
                    "attempted fix as {role}"
                )))
            }
        })
    });

    let result = coordinator
        .run_bakeoff(
            &default_probe_request(ArenaMode::Executable),
            spawn_fn,
            &CancellationToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(result.verdict, ArenaVerdictKind::KeepBase);
    assert!(result.kept_base);
    assert!(result.selected_candidate_id.is_none());
    assert!(result.selected_workspace_ref.is_none());
    assert_eq!(
        result.purged_losers,
        vec!["probe-inv".to_string(), "probe-dom".to_string()]
    );
    assert_eq!(
        *port.discarded.lock().await,
        vec!["ws-probe-inv".to_string(), "ws-probe-dom".to_string()]
    );
    assert_eq!(exit_registry.pending_count(), 0);
    let reports = exit_registry.flush_all_on_exit().await.unwrap();
    assert!(reports.is_empty());
    assert!(port.flushed.lock().await.is_empty());

    assert!(result.candidates.iter().all(|c| !c.selected && c.discarded));
    let contrast = result
        .contrast_record
        .as_ref()
        .expect("contrast record emitted");
    assert_eq!(contrast.version, ARENA_CONTRAST_RECORD_VERSION);
    assert_eq!(contrast.verdict, ArenaVerdictKind::KeepBase);
    assert!(contrast.kept_base);
    assert_eq!(
        contrast.baseline_summary,
        "Base parser fails retry framing check"
    );
    assert_eq!(
        contrast.contenders[0].dimension,
        Some(ArenaProbeDimension::Inv)
    );
    assert_eq!(
        contrast.contenders[1].dimension,
        Some(ArenaProbeDimension::Dom)
    );
}

#[test]
fn parse_verifier_scorecard_supports_keep_base_shorthand_and_rejects_contradictory_winner() {
    let contenders = vec![
        ExecutedContenderOutput {
            idx: 0,
            candidate_id: "probe-inv".to_string(),
            role: "arena-contender-inv".to_string(),
            dimension: Some(ArenaProbeDimension::Inv),
            neutral_label: "Contender A".to_string(),
            model: None,
            output_text: "a".to_string(),
        },
        ExecutedContenderOutput {
            idx: 1,
            candidate_id: "probe-dom".to_string(),
            role: "arena-contender-dom".to_string(),
            dimension: Some(ArenaProbeDimension::Dom),
            neutral_label: "Contender B".to_string(),
            model: None,
            output_text: "b".to_string(),
        },
    ];

    let shorthand = ArenaSubagentOutput::completed("keep").with_structured_output(json!({
        "scores": [
            {"candidate": "Contender A", "score": 0.1},
            {"candidate": "Contender B", "score": 0.2}
        ],
        "winner": "KEEP_BASE",
        "rationale": "neither improved baseline"
    }));
    let parsed = parse_verifier_scorecard(&shorthand, &contenders).unwrap();
    assert_eq!(parsed.verdict, ArenaVerdictKind::KeepBase);
    assert!(parsed.winner_id.is_none());

    let contradictory = ArenaSubagentOutput::completed("bad").with_structured_output(json!({
        "scores": [{"candidate": "Contender A", "score": 0.9}],
        "verdict": "keep_base",
        "winner": "Contender A"
    }));
    assert!(parse_verifier_scorecard(&contradictory, &contenders).is_err());

    // Combined "<neutral_label> (<candidate_id>)" and "(branch_id: <id>)" forms resolve cleanly.
    let combined = ArenaSubagentOutput::completed("combined").with_structured_output(json!({
        "scores": [
            {"candidate": "Contender A (probe-inv)", "score": 0.92, "summary": "inv ok"},
            {"candidate": "Contender B (branch_id: probe-dom)", "score": 0.85, "summary": "dom ok"}
        ],
        "verdict": "select_candidate",
        "winner": "Contender A (probe-inv)",
        "rationale": "Contender A had smaller diff"
    }));
    let parsed_combined = parse_verifier_scorecard(&combined, &contenders).unwrap();
    assert_eq!(parsed_combined.verdict, ArenaVerdictKind::SelectCandidate);
    assert_eq!(parsed_combined.winner_id.as_deref(), Some("probe-inv"));
    assert_eq!(parsed_combined.scores["probe-inv"].score, 0.92);
    assert_eq!(parsed_combined.scores["probe-dom"].score, 0.85);

    // Mismatched or unknown parenthesized aliases fail closed.
    let mismatched = ArenaSubagentOutput::completed("mismatch").with_structured_output(json!({
        "scores": [{"candidate": "Contender A (probe-dom)", "score": 0.5}],
        "verdict": "keep_base",
        "winner": null
    }));
    assert!(parse_verifier_scorecard(&mismatched, &contenders).is_err());

    let unknown_alias = ArenaSubagentOutput::completed("unknown").with_structured_output(json!({
        "scores": [{"candidate": "Contender A (not-a-candidate)", "score": 0.5}],
        "verdict": "keep_base",
        "winner": null
    }));
    assert!(parse_verifier_scorecard(&unknown_alias, &contenders).is_err());

    // compose_guidance must not select a single executable winner.
    let compose_with_winner =
        ArenaSubagentOutput::completed("compose-bad").with_structured_output(json!({
            "scores": [{"candidate": "Contender A", "score": 0.8}],
            "verdict": "compose_guidance",
            "winner": "Contender A",
            "rationale": "combine both"
        }));
    assert!(parse_verifier_scorecard(&compose_with_winner, &contenders).is_err());

    let compose_null_winner =
        ArenaSubagentOutput::completed("compose-ok").with_structured_output(json!({
            "scores": [{"candidate": "Contender A", "score": 0.8}],
            "verdict": "compose_guidance",
            "winner": null,
            "rationale": "combine INV verification with DOM contract"
        }));
    let parsed_compose = parse_verifier_scorecard(&compose_null_winner, &contenders).unwrap();
    assert_eq!(parsed_compose.verdict, ArenaVerdictKind::ComposeGuidance);
    assert!(parsed_compose.winner_id.is_none());

    // A literal candidate named `keep_base` is resolved as a candidate rather than coerced to KeepBase.
    let named_keep_base = vec![ExecutedContenderOutput {
        idx: 0,
        candidate_id: "keep_base".to_string(),
        role: "arena-contender-a".to_string(),
        dimension: None,
        neutral_label: "Contender A".to_string(),
        model: None,
        output_text: "done".to_string(),
    }];
    let literal_select = ArenaSubagentOutput::completed("literal").with_structured_output(json!({
        "scores": [{"candidate": "keep_base", "score": 0.9}],
        "verdict": "select_candidate",
        "winner": "keep_base"
    }));
    let parsed_literal = parse_verifier_scorecard(&literal_select, &named_keep_base).unwrap();
    assert_eq!(parsed_literal.verdict, ArenaVerdictKind::SelectCandidate);
    assert_eq!(parsed_literal.winner_id.as_deref(), Some("keep_base"));
}

#[tokio::test]
async fn rollout_recorder_persists_contrast_record_from_completed_bakeoff() {
    use crate::rollout::{RolloutItem, RolloutRecorder};

    let tmp = tempfile::TempDir::new().unwrap();
    let recorder = Arc::new(
        RolloutRecorder::new_in_dir("arena-contrast-e2e", "mock-model", tmp.path())
            .await
            .unwrap(),
    );
    let rollout_path = recorder.path().to_path_buf();

    let port = Arc::new(ContrastMockPort::default());
    let exit_registry = ArenaExitFlushRegistry::new();
    let coordinator = ExecutableArenaCoordinator::new(exit_registry.clone())
        .with_sandbox_backend(SandboxBackendKind::Seatbelt)
        .with_workspace_port(port)
        .with_rollout_recorder(recorder);

    let mut request = default_probe_request(ArenaMode::Executable);
    request.workstream = Some("retry-fix".to_string());

    let spawn_fn: ArenaSpawnFn = Arc::new(|spec, _cancel| {
        Box::pin(async move {
            let is_verifier = matches!(
                &spec.target,
                alan_agent_protocol::SpawnTarget::AdHocSubagent { role }
                if role == "arena-verifier"
            );
            if is_verifier {
                Ok(
                    ArenaSubagentOutput::completed("compose").with_structured_output(json!({
                        "scores": [
                            {"candidate": "Contender A", "score": 0.72, "summary": "inv check"},
                            {"candidate": "Contender B", "score": 0.75, "summary": "dom fix"}
                        ],
                        "verdict": "compose_guidance",
                        "winner": null,
                        "rationale": "Combine INV test discipline with DOM contract fix"
                    })),
                )
            } else {
                Ok(ArenaSubagentOutput::completed("contender done"))
            }
        })
    });

    let result = coordinator
        .run_bakeoff(&request, spawn_fn, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.verdict, ArenaVerdictKind::ComposeGuidance);
    assert!(result.selected_candidate_id.is_none());
    assert!(result.selected_workspace_ref.is_none());
    assert_eq!(exit_registry.pending_count(), 0);

    let history = RolloutRecorder::load_history(&rollout_path).await.unwrap();
    let persisted: Vec<ArenaContrastRecord> = history
        .iter()
        .filter_map(|item| match item {
            RolloutItem::Message(msg) => msg.content.as_deref(),
            _ => None,
        })
        .flat_map(ArenaContrastRecord::extract_from_rollout_text)
        .collect();
    assert_eq!(persisted.len(), 1);
    assert_eq!(persisted[0].verdict, ArenaVerdictKind::ComposeGuidance);
    assert!(persisted[0].selected_candidate_id.is_none());
    assert_eq!(persisted[0].workstream.as_deref(), Some("retry-fix"));
}

#[test]
fn contrast_record_scrubs_secrets_rejects_raw_host_paths_and_roundtrips_rollout_text() {
    let record = ArenaContrastRecord {
        version: ARENA_CONTRAST_RECORD_VERSION,
        mode: ArenaMode::Executable,
        base_branch_id: "base".to_string(),
        baseline_summary: "Auth header Bearer sk-secret-token-1234567890 failed".to_string(),
        verdict: ArenaVerdictKind::SelectCandidate,
        kept_base: false,
        selected_candidate_id: Some("probe-dom".to_string()),
        verifier_rationale: Some(
            "DOM contender fixed contract; key sk-ant-api03-secretvalue987654321 scrubbed"
                .to_string(),
        ),
        workstream: Some("auth-fix".to_string()),
        rollout_ref: Some("rollout-9".to_string()),
        contenders: vec![ArenaContrastContender {
            candidate_id: "probe-dom".to_string(),
            role: "arena-contender-dom".to_string(),
            dimension: Some(ArenaProbeDimension::Dom),
            model: Some("model-b".to_string()),
            diff_summary: Some("1 file changed in src/auth.rs".to_string()),
            checks_summary: Some("cargo test: 5 passed, 0 failed".to_string()),
            score: Some(0.95),
            verifier_summary: Some("clean fix".to_string()),
            selected: true,
            discarded: false,
        }],
    };

    let formatted = record.to_rollout_evidence_text().unwrap();
    validate_no_raw_host_path(&formatted).unwrap();
    assert!(!formatted.contains("sk-secret-token-1234567890"));
    assert!(!formatted.contains("sk-ant-api03-secretvalue987654321"));

    let parsed = ArenaContrastRecord::parse_rollout_evidence_block(&formatted).unwrap();
    assert_eq!(parsed.selected_candidate_id.as_deref(), Some("probe-dom"));
    assert!(!parsed.baseline_summary.contains("sk-secret-token"));

    // Extract skips poisoned blocks containing raw Host paths while returning valid ones.
    let poisoned_json = serde_json::to_string(&ArenaContrastRecord {
        baseline_summary: "Leaked /Users/alice/private/project/src/lib.rs".to_string(),
        ..record.clone()
    })
    .unwrap();
    let combined = format!(
        "prefix\n{ARENA_CONTRAST_RECORD_BEGIN}\n{poisoned_json}\n{ARENA_CONTRAST_RECORD_END}\n\
         middle\n{formatted}\nsuffix"
    );
    let extracted = ArenaContrastRecord::extract_from_rollout_text(&combined);
    assert_eq!(extracted.len(), 1);
    assert_eq!(extracted[0], parsed);

    // Direct validation fails closed on raw Host paths.
    let raw_path_record = ArenaContrastRecord {
        verifier_rationale: Some("Edited /Users/bob/System Store/workspaces/1/lib.rs".to_string()),
        ..record
    };
    assert!(matches!(
        raw_path_record.validate_and_scrub().unwrap_err(),
        ExecutableArenaError::RawHostPathRejected(_)
    ));
}

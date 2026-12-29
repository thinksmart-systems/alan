use std::fs;
use std::sync::{Arc, Mutex};

use alan_llm::{GenerationRequest, GenerationResponse, LlmProvider};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use super::reflection::{
    DEFAULT_REFLECTION_MIN_ROLLOUTS, DreamAnalyzedReflection, DreamReflectionProposal,
    ReflectionDimension, ReflectionTargetKind, TransferableExperience,
    aggregate_recurring_reflections, apply_reflection_proposal, persist_reflection_proposals,
};
use super::{DreamAnalysisPatch, DreamBudget, DreamOrganizePlan, run_memory_dream_with_client};
use crate::llm::LlmClient;
use crate::rollout::RolloutMessageRole;
use crate::runtime::memory_dream::dream_regression_tests::record_for_store;
use crate::skills::{SkillContentSource, SkillScope, load_skill_from_content};

fn make_candidate(
    rollout: &str,
    pattern_key: &str,
    summary: &str,
    cue: &str,
) -> DreamAnalyzedReflection {
    DreamAnalyzedReflection {
        target_kind: ReflectionTargetKind::SkillDraft,
        target_path: "skills/ledger-reconcile/SKILL.md".into(),
        pattern_key: pattern_key.into(),
        summary: summary.into(),
        evidence_rollout: rollout.into(),
        unified_diff: Some(
            "+---\n+name: ledger-reconcile\n+description: Reconcile ledger CSVs.\n+metadata:\n+  short-description: Verify reconciliation outputs against artifacts\n+---\n\n+# Ledger\n"
                .into(),
        ),
        dimension: Some(ReflectionDimension::Inv),
        experience: Some(TransferableExperience {
            cue: cue.into(),
            lesson: "Verify actual generated artifacts.".into(),
            evidence: "TOOL RESULT showed reconciliation mismatch.".into(),
        }),
        companion_scripts: Vec::new(),
    }
}

fn make_proposal(
    id: &str,
    kind: ReflectionTargetKind,
    target_path: &str,
    pattern_key: &str,
    summary: &str,
    unified_diff: Option<&str>,
) -> DreamReflectionProposal {
    DreamReflectionProposal {
        id: id.into(),
        target_kind: kind,
        target_path: target_path.into(),
        pattern_key: pattern_key.into(),
        summary: summary.into(),
        evidence_rollouts: vec!["r1".into(), "r2".into()],
        unified_diff: unified_diff.map(str::to_string),
        dimension: Some(ReflectionDimension::Inv),
        experience: None,
        companion_scripts: Vec::new(),
        eval_delta_summary: None,
        created_at: "2026-12-23T00:00:00Z".into(),
    }
}

#[test]
fn clusters_drifting_pattern_keys_for_same_friction_across_rollouts() {
    let candidates = vec![
        make_candidate(
            "rollout-1",
            "smoke-test-not-artifact-verification",
            "Used quick smoke test instead of verifying reconciliation artifact outputs",
            "When verifying ledger reconciliation outputs",
        ),
        make_candidate(
            "rollout-2",
            "ad-hoc-awk-smoke-test-on-reconciliation",
            "Ran ad-hoc awk smoke test on reconciliation instead of full artifact verification",
            "When checking reconciliation artifacts",
        ),
    ];
    let proposals = aggregate_recurring_reflections(&candidates, DEFAULT_REFLECTION_MIN_ROLLOUTS);
    assert_eq!(proposals.len(), 1);
    assert_eq!(
        proposals[0].evidence_rollouts,
        vec!["rollout-1", "rollout-2"]
    );
    assert_eq!(proposals[0].dimension, Some(ReflectionDimension::Inv));
}

#[test]
fn does_not_false_merge_distinct_failure_modes_on_same_skill() {
    let candidates = vec![
        make_candidate(
            "rollout-1",
            "missing-yaml-frontmatter",
            "Skill draft failed validation because YAML frontmatter header was omitted",
            "When drafting a new SKILL.md",
        ),
        make_candidate(
            "rollout-2",
            "csv-decimal-rounding-error",
            "Reconciliation script used float arithmetic causing CSV decimal rounding drift",
            "When computing multi-currency FX totals",
        ),
    ];
    let proposals = aggregate_recurring_reflections(&candidates, DEFAULT_REFLECTION_MIN_ROLLOUTS);
    assert!(proposals.is_empty(), "must not false-merge: {proposals:?}");

    // Even when two distinct failures share two key tokens (`csv`, `decimal`), distinct
    // summaries and cues must not false-merge into a recurring proposal.
    let two_shared_key_words = vec![
        make_candidate(
            "rollout-1",
            "csv-decimal-rounding",
            "Used binary float arithmetic causing half-even rounding drift on FX totals",
            "When rounding multi-currency invoice payouts",
        ),
        make_candidate(
            "rollout-2",
            "csv-decimal-parsing",
            "Unescaped embedded commas broke row column splitting during ingestion",
            "When reading raw vendor ledger imports",
        ),
    ];
    let proposals =
        aggregate_recurring_reflections(&two_shared_key_words, DEFAULT_REFLECTION_MIN_ROLLOUTS);
    assert!(
        proposals.is_empty(),
        "two shared key words alone must not false-merge: {proposals:?}"
    );
}

#[test]
fn strict_skill_draft_with_short_description_applies_and_parses_cleanly() {
    let temp = tempfile::TempDir::new().unwrap();
    let (memory_dir, skills_root) = (temp.path().join("memory"), temp.path().join("skills"));
    fs::create_dir_all(&memory_dir).unwrap();
    fs::create_dir_all(&skills_root).unwrap();

    let proposal = make_proposal(
        "refl-strict000001",
        ReflectionTargetKind::SkillDraft,
        "ledger-reconcile/SKILL.md",
        "smoke-test-not-artifact-verification",
        "Verify reconciliation artifacts deterministically",
        Some(
            "+---\n+name: ledger-reconcile\n+description: Reconcile ledger CSVs and verify output artifacts.\n+metadata:\n+  short-description: Deterministic ledger CSV reconciliation and artifact checks\n+---\n\n+# Ledger Reconcile\n",
        ),
    );
    persist_reflection_proposals(&memory_dir, std::slice::from_ref(&proposal)).unwrap();
    let outcome = apply_reflection_proposal(&memory_dir, Some(&skills_root), &proposal.id).unwrap();
    let written = fs::read_to_string(&outcome.target_path).unwrap();
    let skill = load_skill_from_content(
        &written,
        &outcome.target_path,
        SkillScope::Descriptor,
        SkillContentSource::File(outcome.target_path.clone()),
        None,
    )
    .unwrap();
    let short_desc = skill
        .metadata
        .effective_short_description()
        .expect("short-description must be present");
    assert!(!short_desc.trim().is_empty() && short_desc.chars().count() <= 160);
}

struct CapturingProvider(Arc<Mutex<Vec<String>>>, Mutex<Vec<String>>);

#[async_trait]
impl LlmProvider for CapturingProvider {
    async fn generate(&mut self, req: GenerationRequest) -> anyhow::Result<GenerationResponse> {
        let prompt = req
            .messages
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        self.0.lock().unwrap().push(prompt);
        Ok(GenerationResponse {
            content: self.1.lock().unwrap().remove(0),
            thinking: None,
            thinking_signature: None,
            redacted_thinking: vec![],
            tool_calls: vec![],
            usage: None,
            finish_reason: None,
            provider_response_id: None,
            provider_response_status: None,
            warnings: vec![],
        })
    }

    async fn chat(&mut self, _sys: Option<&str>, _user: &str) -> anyhow::Result<String> {
        Ok(String::new())
    }

    async fn generate_stream(
        &mut self,
        _req: GenerationRequest,
    ) -> anyhow::Result<tokio::sync::mpsc::Receiver<alan_llm::StreamChunk>> {
        let (_tx, rx) = tokio::sync::mpsc::channel(1);
        Ok(rx)
    }

    fn provider_name(&self) -> &'static str {
        "capturing-mock"
    }
}

#[tokio::test]
async fn passes_pending_pattern_keys_read_only_into_analyze_without_leaking_secrets_or_host_paths()
{
    let temp = tempfile::TempDir::new().unwrap();
    let (memory_dir, rollouts_dir) = (temp.path().join("memory"), temp.path().join("rollouts"));
    fs::create_dir_all(&memory_dir).unwrap();
    fs::create_dir_all(&rollouts_dir).unwrap();

    let safe_with_secret = make_proposal(
        "refl-pend00000001",
        ReflectionTargetKind::SkillDraft,
        "skills/ledger-reconcile/SKILL.md",
        "smoke-test-not-artifact-verification",
        "Verify artifacts; never log sk-1234567890abcdefghijklmnop",
        None,
    );
    let secret_in_key = make_proposal(
        "refl-seck00000003",
        ReflectionTargetKind::SkillDraft,
        "skills/ledger-reconcile/SKILL.md",
        "sk-1234567890abcdefghijklmnop",
        "Should be excluded because pattern_key itself contains a credential",
        None,
    );
    let secret_in_path = make_proposal(
        "refl-secp00000004",
        ReflectionTargetKind::SkillDraft,
        "skills/sk-1234567890abcdefghijklmnop/SKILL.md",
        "secret-in-target-path",
        "Should be excluded because target_path itself contains a credential",
        None,
    );
    let leaked_host_path = make_proposal(
        "refl-leak00000002",
        ReflectionTargetKind::SystemDiagnostic,
        "/Users/morris/private/secret",
        "raw-host-path-leak",
        "Observed at /Users/morris/private/secret",
        None,
    );
    persist_reflection_proposals(
        &memory_dir,
        &[
            safe_with_secret,
            secret_in_key,
            secret_in_path,
            leaked_host_path,
        ],
    )
    .unwrap();

    let rec = record_for_store("rollout-ctx-1", &rollouts_dir, &memory_dir).await;
    rec.record_message(RolloutMessageRole::User, Some("Reconcile ledger"), None)
        .await
        .unwrap();
    drop(rec);
    tokio::time::sleep(std::time::Duration::from_millis(25)).await;

    let captured = Arc::new(Mutex::new(Vec::new()));
    let mut client = LlmClient::new(CapturingProvider(
        Arc::clone(&captured),
        Mutex::new(vec![
            serde_json::to_string(&DreamAnalysisPatch::default()).unwrap(),
            serde_json::to_string(&DreamOrganizePlan::default()).unwrap(),
        ]),
    ));
    let outcome = run_memory_dream_with_client(
        &mut client,
        &memory_dir,
        &rollouts_dir,
        DreamBudget::default(),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(outcome.rollouts_processed, 1);

    let prompts = captured.lock().unwrap();
    assert_eq!(prompts.len(), 2);
    let analyze_prompt = &prompts[0];
    assert!(analyze_prompt.contains("<pending_reflection_patterns>"));
    assert!(analyze_prompt.contains("pattern_key=smoke-test-not-artifact-verification"));
    assert!(analyze_prompt.contains("target=skills/ledger-reconcile/SKILL.md"));
    assert!(!analyze_prompt.contains("sk-1234567890"));
    assert!(!analyze_prompt.contains("/Users/morris"));
    assert!(!analyze_prompt.contains("raw-host-path-leak"));
}

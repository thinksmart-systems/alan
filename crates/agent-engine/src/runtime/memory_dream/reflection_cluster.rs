//! Conservative cross-rollout `pattern_key` clustering and read-only pending
//! reflection key hints for the Memory Dream Analyze phase.

use std::collections::{BTreeMap, BTreeSet};

use super::DreamAnalysisPatch;
use super::reflection::{DreamReflectionProposal, ReflectionBucket, ReflectionTargetKind};
use super::reflection_scripts::{
    normalize_pattern_key, sanitize_bounded_text, validate_reflection_target_path,
};
use crate::runtime::executable_arena::validate_no_raw_host_path;

const MAX_PENDING_REFLECTION_HINTS: usize = 20;
const MAX_PENDING_REFLECTION_SUMMARY_CHARS: usize = 120;
const MAX_PENDING_REFLECTION_CONTEXT_CHARS: usize = 3_000;
const MIN_SHARED_SUBSTANTIVE_TOKENS: usize = 2;
const MIN_COMBINED_JACCARD: f64 = 0.5;

const STOPWORDS: &str = concat!(
    "the and for with from that this into onto over under not nor but are was were been being ",
    "have has had did does doing will would could should may might must can when where while ",
    "before after during about above below between through without within using used use ",
    "instead rather only also just very more most some any all each every both few many much ",
    "other such same than then too out off per via non pre post ",
    "skill skills rollout rollouts error errors fail failed failure failures issue issues ",
    "problem fix fixed check checks run running always never ensure avoid add added missing ",
    "repeated recurring workflow friction arena contrast contender select selected keep base ",
    "compose probe inv dom diagnostic system recovery decision point tool result file files ",
    "task step steps"
);

/// Render a compact, secret-scrubbed, zero-raw-Host-path `<pending_reflection_patterns>`
/// XML section for the Analyze prompt from persisted pending proposals and any
/// earlier patches in the current Dream pass.
pub(super) fn render_pending_reflection_keys_section(
    disk_proposals: &[DreamReflectionProposal],
    prior_patches: &[DreamAnalysisPatch],
) -> String {
    let mut lines = Vec::new();
    let mut seen = BTreeSet::new();
    let mut used_chars = 0usize;

    let mut push_hint = |kind: ReflectionTargetKind,
                         raw_path: &str,
                         raw_key: &str,
                         raw_summary: &str| {
        if lines.len() >= MAX_PENDING_REFLECTION_HINTS {
            return;
        }
        let Some(target_path) = validate_reflection_target_path(kind, raw_path) else {
            return;
        };
        let pattern_key = normalize_pattern_key(raw_key);
        if pattern_key.is_empty() {
            return;
        }
        let summary = sanitize_bounded_text(raw_summary, MAX_PENDING_REFLECTION_SUMMARY_CHARS)
            .replace(['\n', '\r'], " ");
        if validate_no_raw_host_path(&target_path).is_err()
            || validate_no_raw_host_path(&summary).is_err()
            || !seen.insert((kind, target_path.clone(), pattern_key.clone()))
        {
            return;
        }
        let kind_label = target_kind_label(kind);
        let line = if summary.is_empty() {
            format!("- [{kind_label}] target={target_path} pattern_key={pattern_key}")
        } else {
            format!("- [{kind_label}] target={target_path} pattern_key={pattern_key} — {summary}")
        };
        let line_chars = line.chars().count() + 1;
        if used_chars + line_chars <= MAX_PENDING_REFLECTION_CONTEXT_CHARS {
            used_chars += line_chars;
            lines.push(line);
        }
    };

    for p in disk_proposals {
        push_hint(p.target_kind, &p.target_path, &p.pattern_key, &p.summary);
    }
    for patch in prior_patches {
        for r in &patch.reflections {
            push_hint(r.target_kind, &r.target_path, &r.pattern_key, &r.summary);
        }
    }

    if lines.is_empty() {
        String::new()
    } else {
        format!(
            "\n\n<pending_reflection_patterns>\n{}\n</pending_reflection_patterns>",
            lines.join("\n")
        )
    }
}

/// Conservatively cluster exact-key reflection buckets whose `pattern_key`s
/// drifted across distinct rollouts while sharing the same
/// `(target_kind, target_path, dimension)` and high substantive token overlap.
pub(super) fn cluster_reflection_buckets(
    buckets: BTreeMap<(ReflectionTargetKind, String, String), ReflectionBucket>,
) -> Vec<((ReflectionTargetKind, String, String), ReflectionBucket)> {
    struct Cluster {
        key: (ReflectionTargetKind, String, String),
        bucket: ReflectionBucket,
        seed_key_tokens: BTreeSet<String>,
        seed_all_tokens: BTreeSet<String>,
    }

    let mut ordered: Vec<_> = buckets.into_iter().collect();
    ordered.sort_by(|((ak, ap, akey), ab), ((bk, bp, bkey), bb)| {
        bb.rollouts
            .len()
            .cmp(&ab.rollouts.len())
            .then_with(|| ak.cmp(bk))
            .then_with(|| ap.cmp(bp))
            .then_with(|| akey.len().cmp(&bkey.len()))
            .then_with(|| akey.cmp(bkey))
    });

    let mut clusters: Vec<Cluster> = Vec::with_capacity(ordered.len());
    for ((target_kind, target_path, pattern_key), bucket) in ordered {
        let key_tokens = extract_substantive_tokens(&pattern_key);
        let all_tokens = extract_bucket_tokens(&pattern_key, &bucket);

        let mut best_match: Option<(usize, f64)> = None;
        for (idx, cluster) in clusters.iter().enumerate() {
            if cluster.key.0 != target_kind
                || cluster.key.1 != target_path
                || cluster.bucket.dimension != bucket.dimension
            {
                continue;
            }
            if let Some(score) = similarity_score(
                &cluster.seed_key_tokens,
                &cluster.seed_all_tokens,
                &key_tokens,
                &all_tokens,
            ) && best_match.is_none_or(|(_, best)| score > best)
            {
                best_match = Some((idx, score));
            }
        }

        if let Some((idx, _)) = best_match {
            merge_bucket(&mut clusters[idx].bucket, bucket);
        } else {
            clusters.push(Cluster {
                key: (target_kind, target_path, pattern_key),
                bucket,
                seed_key_tokens: key_tokens,
                seed_all_tokens: all_tokens,
            });
        }
    }

    clusters.into_iter().map(|c| (c.key, c.bucket)).collect()
}

fn similarity_score(
    seed_key: &BTreeSet<String>,
    seed_all: &BTreeSet<String>,
    cand_key: &BTreeSet<String>,
    cand_all: &BTreeSet<String>,
) -> Option<f64> {
    let key_shared = seed_key.intersection(cand_key).count();
    let all_shared = seed_all.intersection(cand_all).count();
    let all_union = seed_all.union(cand_all).count();
    let combined_jaccard = if all_union == 0 {
        0.0
    } else {
        all_shared as f64 / all_union as f64
    };
    if key_shared >= MIN_SHARED_SUBSTANTIVE_TOKENS
        || (all_shared >= MIN_SHARED_SUBSTANTIVE_TOKENS && combined_jaccard >= MIN_COMBINED_JACCARD)
    {
        Some(combined_jaccard + key_shared as f64)
    } else {
        None
    }
}

fn merge_bucket(target: &mut ReflectionBucket, incoming: ReflectionBucket) {
    target.rollouts.extend(incoming.rollouts);
    if target.summary.is_empty() {
        target.summary = incoming.summary;
    }
    if target.dimension.is_none() {
        target.dimension = incoming.dimension;
    }
    if target.experience.is_none() {
        target.experience = incoming.experience;
    }
    if target.unified_diff.is_none() {
        target.unified_diff = incoming.unified_diff;
    }
    for script in incoming.companion_scripts {
        if !target
            .companion_scripts
            .iter()
            .any(|existing| existing.relative_path == script.relative_path)
        {
            target.companion_scripts.push(script);
        }
    }
}

fn extract_bucket_tokens(pattern_key: &str, bucket: &ReflectionBucket) -> BTreeSet<String> {
    let mut tokens = extract_substantive_tokens(pattern_key);
    tokens.extend(extract_substantive_tokens(&bucket.summary));
    if let Some(exp) = &bucket.experience {
        tokens.extend(extract_substantive_tokens(&exp.cue));
    }
    tokens
}

fn extract_substantive_tokens(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .map(str::to_ascii_lowercase)
        .filter(|tok| {
            tok.len() >= 3
                && !STOPWORDS
                    .split_ascii_whitespace()
                    .any(|w| w == tok.as_str())
        })
        .collect()
}

fn target_kind_label(kind: ReflectionTargetKind) -> &'static str {
    match kind {
        ReflectionTargetKind::SkillPatch => "skill_patch",
        ReflectionTargetKind::SkillDraft => "skill_draft",
        ReflectionTargetKind::UserPreference => "user_preference",
        ReflectionTargetKind::SystemDiagnostic => "system_diagnostic",
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::{Arc, Mutex};

    use alan_llm::{GenerationRequest, GenerationResponse, LlmProvider};
    use async_trait::async_trait;
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::llm::LlmClient;
    use crate::rollout::{RolloutMessageRole, RolloutRecorder};
    use crate::runtime::memory_dream::reflection::{
        DEFAULT_REFLECTION_MIN_ROLLOUTS, DreamAnalyzedReflection, ReflectionDimension,
        TransferableExperience, aggregate_recurring_reflections, apply_reflection_proposal,
        persist_reflection_proposals,
    };
    use crate::runtime::memory_dream::{
        DreamBudget, DreamOrganizePlan, run_memory_dream_with_client,
    };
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
        let proposals =
            aggregate_recurring_reflections(&candidates, DEFAULT_REFLECTION_MIN_ROLLOUTS);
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
        let proposals =
            aggregate_recurring_reflections(&candidates, DEFAULT_REFLECTION_MIN_ROLLOUTS);
        assert!(proposals.is_empty(), "must not false-merge: {proposals:?}");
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
        let outcome =
            apply_reflection_proposal(&memory_dir, Some(&skills_root), &proposal.id).unwrap();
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
        let leaked_host_path = make_proposal(
            "refl-leak00000002",
            ReflectionTargetKind::SystemDiagnostic,
            "/Users/morris/private/secret",
            "raw-host-path-leak",
            "Observed at /Users/morris/private/secret",
            None,
        );
        persist_reflection_proposals(&memory_dir, &[safe_with_secret, leaked_host_path]).unwrap();

        let rec = RolloutRecorder::new_in_dir("rollout-ctx-1", "mock-model", &rollouts_dir)
            .await
            .unwrap();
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
}

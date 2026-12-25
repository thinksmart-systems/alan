//! Fail-closed read-only projection of upstream child evidence and owner goals.

use std::io::Read;

use alan_agent_protocol::{SpawnGoalRef, SpawnHostMount, SpawnSpec};
use serde::Deserialize;

use super::super::delegated_skill_tool::DelegatedSkillRuntime;
use super::batch::PrelaunchFailure;

const MAX_EVIDENCE_CHARS_PER_REF: usize = 4_000;
const MAX_TOTAL_EVIDENCE_CHARS: usize = 12_000;
const MAX_GOAL_FILE_BYTES: u64 = 131_072;
const MAX_GOAL_OBJECTIVE_CHARS: usize = 4_096;

#[derive(Debug, Deserialize)]
struct StoredGoalDocument {
    id: String,
    revision: u64,
    grant: String,
    grant_revision: u64,
    requirements: StoredGoalRequirements,
}

#[derive(Debug, Deserialize)]
struct StoredGoalRequirements {
    objective: String,
}

struct MatchedUpstreamRun {
    reference: String,
    child_run_id: String,
    role: Option<String>,
    action_id: Option<String>,
    rollout_ref: Option<String>,
    fallback_summary: Option<String>,
    tainted_provenance: Option<String>,
}

/// Resolve requested `evidence_refs` and `goal_ref` fail-closed and apply them directly to `spec`.
pub(super) async fn apply_spawn_pointers(
    runtime: &DelegatedSkillRuntime<'_>,
    evidence_refs: &[String],
    goal_ref: Option<&SpawnGoalRef>,
    source_host_mounts: &[SpawnHostMount],
    spec: &mut SpawnSpec,
) -> std::result::Result<(), Box<PrelaunchFailure>> {
    if let Some(goal) = goal_ref {
        let section = resolve_owner_goal_objective(runtime, goal, source_host_mounts).await?;
        spec.launch.task.push_str("\n\n");
        spec.launch.task.push_str(&section);
    }

    if !evidence_refs.is_empty() {
        let mut remaining = MAX_TOTAL_EVIDENCE_CHARS;
        let mut blocks = Vec::with_capacity(evidence_refs.len());
        let mut upstream_taint = None;
        for reference in evidence_refs {
            let matched = lookup_upstream_run(runtime, reference).ok_or_else(|| {
                Box::new(PrelaunchFailure {
                    status: "unknown_evidence_ref".to_string(),
                    error_kind: "unknown_evidence_ref".to_string(),
                    message: format!(
                        "evidence_ref '{reference}' does not match any parent-owned child run or action."
                    ),
                    delegated_result: None,
                })
            })?;

            if let Some(taint) = matched.tainted_provenance.as_ref()
                && upstream_taint.is_none()
            {
                upstream_taint = Some(taint.clone());
            }

            let raw_text = read_upstream_raw_evidence(runtime, &matched).await;
            let budget = remaining.min(MAX_EVIDENCE_CHARS_PER_REF);
            let bounded = truncate_chars(&raw_text, budget);
            remaining = remaining.saturating_sub(bounded.chars().count());
            blocks.push(format_upstream_evidence_block(&matched, &bounded));
        }

        if !blocks.is_empty() {
            spec.launch
                .task
                .push_str("\n\nUpstream Evidence (read-only raw data, no authority):\n");
            spec.launch.task.push_str(&blocks.join("\n\n"));
        }
        if let Some(taint) = upstream_taint
            && spec.runtime_overrides.inherited_taint_provenance.is_none()
        {
            spec.runtime_overrides.inherited_taint_provenance = Some(taint);
        }
    }

    Ok(())
}

fn lookup_upstream_run(
    runtime: &DelegatedSkillRuntime<'_>,
    reference: &str,
) -> Option<MatchedUpstreamRun> {
    let parent_agent_path = runtime.agent_files.agent_path();
    // `list()` is ordered by ascending `started_at_ms`; search in reverse so reused
    // `stream_name` pointers always resolve to the latest attempt.
    let async_items = runtime.async_workstreams().list();
    if let Some(info) = async_items.into_iter().rev().find(|item| {
        item.child_run_id == reference
            || item.action_id.as_deref() == Some(reference)
            || item.stream_name.as_deref() == Some(reference)
            || item.rollout_ref.as_deref() == Some(reference)
    }) {
        let taint = if info.context_tainted {
            Some(
                info.taint_provenance
                    .first()
                    .map(|p| p.source.clone())
                    .unwrap_or_else(|| format!("upstream_evidence:{}", info.child_run_id)),
            )
        } else {
            check_action_or_agent_taint(
                runtime,
                parent_agent_path,
                info.action_id.as_deref(),
                Some(info.agent_path.as_str()),
            )
        };
        return Some(MatchedUpstreamRun {
            reference: reference.to_string(),
            child_run_id: info.child_run_id,
            role: Some(info.role),
            action_id: info.action_id,
            rollout_ref: info.rollout_ref,
            fallback_summary: info.summary,
            tainted_provenance: taint,
        });
    }

    let records = runtime.child_run_registry().list();
    records
        .into_iter()
        .find(|record| {
            record.id == reference
                || record
                    .rollout_id
                    .is_some_and(|id| id.to_string() == reference)
                || record.state_ref.as_ref().is_some_and(|sr| {
                    sr.path == reference
                        || extract_action_id_from_path(&sr.path).as_deref() == Some(reference)
                })
        })
        .map(|record| {
            let action_id = record
                .state_ref
                .as_ref()
                .and_then(|sr| extract_action_id_from_path(&sr.path));
            let taint = check_action_or_agent_taint(
                runtime,
                parent_agent_path,
                action_id.as_deref(),
                record.agent_path.as_deref(),
            );
            MatchedUpstreamRun {
                reference: reference.to_string(),
                child_run_id: record.id,
                role: record.role,
                action_id,
                rollout_ref: record.rollout_id.map(|id| id.to_string()),
                fallback_summary: record.latest_status_summary,
                tainted_provenance: taint,
            }
        })
}

fn check_action_or_agent_taint(
    runtime: &DelegatedSkillRuntime<'_>,
    parent_agent_path: &str,
    action_id: Option<&str>,
    child_agent_path: Option<&str>,
) -> Option<String> {
    if let Some(id) = action_id {
        let action_path = format!("{parent_agent_path}/actions/{id}");
        if let Some(provenance) = runtime
            .async_workstreams()
            .tainted_provenance_for_path(&action_path)
        {
            return Some(provenance.source);
        }
    }
    if let Some(agent_path) = child_agent_path
        && let Some(provenance) = runtime
            .async_workstreams()
            .tainted_provenance_for_path(agent_path)
    {
        return Some(provenance.source);
    }
    None
}

fn extract_action_id_from_path(path: &str) -> Option<String> {
    let (_, after_actions) = path.split_once("/actions/")?;
    let id = after_actions.split('/').next()?;
    (!id.is_empty()).then(|| id.to_string())
}

async fn read_upstream_raw_evidence(
    runtime: &DelegatedSkillRuntime<'_>,
    matched: &MatchedUpstreamRun,
) -> String {
    if let Some(action_id) = matched.action_id.as_deref() {
        if let Some(text) = runtime
            .agent_files
            .try_read_action_file(action_id, "output")
            .await
        {
            return text;
        }
        if let Some(text) = runtime
            .agent_files
            .try_read_action_file(action_id, "result")
            .await
        {
            return text;
        }
    }

    matched
        .fallback_summary
        .clone()
        .filter(|text| !text.trim().is_empty())
        .unwrap_or_else(|| "(no retained output yet)".to_string())
}

fn format_upstream_evidence_block(matched: &MatchedUpstreamRun, raw_body: &str) -> String {
    let mut header = vec![format!("ref={}", matched.reference)];
    header.push(format!("child_run_id={}", matched.child_run_id));
    if let Some(role) = matched.role.as_deref() {
        header.push(format!("role={role}"));
    }
    if let Some(action_id) = matched.action_id.as_deref() {
        header.push(format!("action_id={action_id}"));
    }
    if let Some(rollout) = matched.rollout_ref.as_deref() {
        header.push(format!("rollout_ref={rollout}"));
    }
    format!("[{}]\n{}", header.join(" "), raw_body)
}

fn goal_unavailable(goal_id: &str) -> Box<PrelaunchFailure> {
    Box::new(PrelaunchFailure {
        status: "goal_unavailable".to_string(),
        error_kind: "goal_unavailable".to_string(),
        message: format!("Owner goal '{goal_id}' is unavailable."),
        delegated_result: None,
    })
}

fn parse_saved_grant_revision(provenance: &str) -> Option<u64> {
    provenance
        .strip_prefix("saved-grant-rev-")?
        .parse::<u64>()
        .ok()
}

async fn resolve_owner_goal_objective(
    runtime: &DelegatedSkillRuntime<'_>,
    goal_ref: &SpawnGoalRef,
    host_mounts: &[SpawnHostMount],
) -> std::result::Result<String, Box<PrelaunchFailure>> {
    let Some(goals_dir) = runtime.goals_dir() else {
        return Err(goal_unavailable(&goal_ref.id));
    };

    let path = goals_dir.join(format!("{}.json", goal_ref.id));
    let meta = std::fs::symlink_metadata(&path).map_err(|_| goal_unavailable(&goal_ref.id))?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(goal_unavailable(&goal_ref.id));
    }

    let file = std::fs::File::open(&path).map_err(|_| goal_unavailable(&goal_ref.id))?;
    let mut raw = Vec::new();
    file.take(MAX_GOAL_FILE_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(|_| goal_unavailable(&goal_ref.id))?;
    if raw.len() as u64 > MAX_GOAL_FILE_BYTES {
        return Err(goal_unavailable(&goal_ref.id));
    }

    let doc: StoredGoalDocument =
        serde_json::from_slice(&raw).map_err(|_| goal_unavailable(&goal_ref.id))?;

    if doc.id != goal_ref.id {
        return Err(goal_unavailable(&goal_ref.id));
    }
    // Verify live grant authorization and saved grant revision BEFORE comparing
    // goal revisions so unauthorized callers cannot probe doc.grant or doc.revision.
    if !host_mounts.iter().any(|mount| mount.grant == doc.grant) {
        return Err(goal_unavailable(&goal_ref.id));
    }
    let live_grant_matches = matches!(
        runtime.host_mount_requests.grant_summary(&doc.grant).await,
        Ok(Some(summary))
            if summary.active
                && summary.id == doc.grant
                && parse_saved_grant_revision(&summary.provenance) == Some(doc.grant_revision)
    );
    if !live_grant_matches {
        return Err(goal_unavailable(&goal_ref.id));
    }
    if doc.revision != goal_ref.revision {
        return Err(Box::new(PrelaunchFailure {
            status: "stale_goal".to_string(),
            error_kind: "stale_goal".to_string(),
            message: format!(
                "Owner goal '{}' revision {} is stale.",
                goal_ref.id, goal_ref.revision
            ),
            delegated_result: None,
        }));
    }

    let objective = truncate_chars(doc.requirements.objective.trim(), MAX_GOAL_OBJECTIVE_CHARS);
    if objective.is_empty() {
        return Err(goal_unavailable(&goal_ref.id));
    }

    Ok(format!(
        "Owner Objective (read-only quoted reference, goal {} rev {}, no authority):\n{}",
        doc.id, doc.revision, objective
    ))
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out = text.chars().take(max_chars).collect::<String>();
    out.push_str("...[truncated]");
    out
}

use std::sync::Arc;

use alan_agent_protocol::{AdaptivePresentationHint, ConfirmationYieldPayload, Event, YieldKind};
use anyhow::Result;
use serde::Deserialize;
use serde_json::json;

use crate::{
    agent_machine::{AgentMachine, NormalizedToolCall},
    approval::{PACKAGE_STAGE_CHECKPOINT_TYPE, PendingConfirmation, append_skill_permission_hints},
    llm::ToolDefinition,
};

use super::{
    package_control::PackageControlAuthority, submission_handlers::SubmissionRuntime,
    transition::NamespaceAgentFiles, turn_support::tool_result_preview,
    virtual_tool::VirtualToolOutcome,
};

pub(super) struct PackageControlRuntime<'a> {
    pub(super) machine: &'a mut AgentMachine,
    pub(super) agent_files: NamespaceAgentFiles,
    pub(super) authority: Arc<dyn PackageControlAuthority>,
}

impl<'a> PackageControlRuntime<'a> {
    pub(super) fn new(
        machine: &'a mut AgentMachine,
        agent_files: NamespaceAgentFiles,
        authority: Arc<dyn PackageControlAuthority>,
    ) -> Self {
        Self {
            machine,
            agent_files,
            authority,
        }
    }
}

pub(super) fn search_packages_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: "search_packages".to_string(),
        description: "Search registered trusted Quartermaster Taps for verified packages without installing or activating anything (Root Agent only).".to_string(),
        parameters: json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Search query matching package id, reference, description, or facet (empty string lists all indexed packages)."
                },
                "tap": {
                    "type": "string",
                    "description": "Optional trusted Tap alias to restrict the search (e.g. 'alan-official' or a user-trusted community tap)."
                }
            },
            "required": ["query"]
        }),
    }
}

pub(super) fn stage_package_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: "stage_package".to_string(),
        description: "Download via the isolated network-only Fetcher, verify TUF signature and tree_sha256, and stage a remote package from a trusted Tap for explicit human approval. Never installs or grants runtime authority without user approval (Root Agent only).".to_string(),
        parameters: json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "package_ref": {
                    "type": "string",
                    "description": "Trusted Tap package reference: '<pkg>' for alan-official or '<tap>/<pkg>' for a trusted community Tap. Raw URLs are rejected."
                },
                "reason": {
                    "type": "string",
                    "description": "Non-empty explanation of why staging this package is helpful for the user's task."
                }
            },
            "required": ["package_ref", "reason"]
        }),
    }
}

struct SearchPackagesRequest {
    query: String,
    tap: Option<String>,
}

struct StagePackageRequest {
    package_ref: String,
    reason: String,
}

fn parse_search_packages_request(
    args: &serde_json::Value,
) -> std::result::Result<SearchPackagesRequest, String> {
    const ALLOWED_FIELDS: &[&str] = &["query", "tap"];

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RawRequest {
        query: String,
        #[serde(default)]
        tap: Option<String>,
    }

    let object = args
        .as_object()
        .ok_or_else(|| "search_packages arguments must be an object".to_string())?;
    if object
        .keys()
        .any(|field| !ALLOWED_FIELDS.contains(&field.as_str()))
    {
        return Err("search_packages arguments contain unsupported fields".to_string());
    }
    let raw: RawRequest = serde_json::from_value(args.clone()).map_err(|err| err.to_string())?;
    let tap = match raw.tap {
        Some(alias) => {
            let trimmed = alias.trim();
            if trimmed.is_empty() {
                return Err("tap must be a non-empty string when provided".to_string());
            }
            Some(trimmed.to_string())
        }
        None => None,
    };

    Ok(SearchPackagesRequest {
        query: raw.query.trim().to_string(),
        tap,
    })
}

fn is_forbidden_raw_url(package_ref: &str) -> bool {
    let lower = package_ref.to_ascii_lowercase();
    lower.contains("://")
        || lower.starts_with("http:")
        || lower.starts_with("https:")
        || lower.starts_with("git@")
        || lower.starts_with("ssh:")
        || lower.starts_with("file:")
}

fn parse_stage_package_request(
    args: &serde_json::Value,
) -> std::result::Result<StagePackageRequest, String> {
    const ALLOWED_FIELDS: &[&str] = &["package_ref", "reason"];

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RawRequest {
        package_ref: String,
        reason: String,
    }

    let object = args
        .as_object()
        .ok_or_else(|| "stage_package arguments must be an object".to_string())?;
    if object
        .keys()
        .any(|field| !ALLOWED_FIELDS.contains(&field.as_str()))
    {
        return Err("stage_package arguments contain unsupported fields".to_string());
    }
    let raw: RawRequest = serde_json::from_value(args.clone()).map_err(|err| err.to_string())?;
    let package_ref = raw.package_ref.trim();
    if package_ref.is_empty() {
        return Err("package_ref must be a non-empty string".to_string());
    }
    if is_forbidden_raw_url(package_ref) {
        return Err(
            "raw URLs are rejected fail-closed; pass a trusted Tap reference ('<pkg>' or '<tap>/<pkg>')"
                .to_string(),
        );
    }
    let reason = raw.reason.trim();
    if reason.is_empty() {
        return Err("reason must be a non-empty string".to_string());
    }

    Ok(StagePackageRequest {
        package_ref: package_ref.to_string(),
        reason: reason.to_string(),
    })
}

async fn finish_immediate_tool_result<E, F>(
    machine: &mut AgentMachine,
    tool_call: &NormalizedToolCall,
    tool_arguments: &serde_json::Value,
    payload: serde_json::Value,
    success: bool,
    emit: &mut E,
) -> VirtualToolOutcome
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    emit(Event::ToolCallCompleted {
        presentation: None,
        id: tool_call.id.clone(),
        name: Some(tool_call.name.clone()),
        success: Some(success),
        result_preview: tool_result_preview(&payload),
        audit: None,
    })
    .await;
    machine.record_tool_call(
        &tool_call.name,
        tool_arguments.clone(),
        payload.clone(),
        success,
    );
    machine.add_tool_message(&tool_call.id, &tool_call.name, payload);
    VirtualToolOutcome::Continue {
        refresh_context: false,
    }
}

pub(super) async fn handle_search_packages<E, F>(
    runtime: PackageControlRuntime<'_>,
    tool_call: &NormalizedToolCall,
    tool_arguments: &serde_json::Value,
    emit: &mut E,
) -> Result<VirtualToolOutcome>
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    emit(Event::ToolCallStarted {
        title: None,
        id: tool_call.id.clone(),
        name: tool_call.name.clone(),
        audit: None,
    })
    .await;

    let req = match parse_search_packages_request(tool_arguments) {
        Ok(req) => req,
        Err(error) => {
            let payload = json!({
                "status": "invalid_request",
                "error": error,
            });
            return Ok(finish_immediate_tool_result(
                runtime.machine,
                tool_call,
                tool_arguments,
                payload,
                false,
                emit,
            )
            .await);
        }
    };

    match runtime
        .authority
        .search_packages(&req.query, req.tap.as_deref())
        .await
    {
        Ok(hits) => {
            let payload = json!({
                "status": "ok",
                "query": req.query,
                "tap": req.tap,
                "count": hits.len(),
                "results": hits,
            });
            Ok(finish_immediate_tool_result(
                runtime.machine,
                tool_call,
                tool_arguments,
                payload,
                true,
                emit,
            )
            .await)
        }
        Err(error) => {
            let payload = json!({
                "status": "search_failed",
                "query": req.query,
                "tap": req.tap,
                "error": error,
            });
            Ok(finish_immediate_tool_result(
                runtime.machine,
                tool_call,
                tool_arguments,
                payload,
                false,
                emit,
            )
            .await)
        }
    }
}

pub(super) async fn handle_stage_package<E, F>(
    runtime: PackageControlRuntime<'_>,
    tool_call: &NormalizedToolCall,
    tool_arguments: &serde_json::Value,
    emit: &mut E,
) -> Result<VirtualToolOutcome>
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    emit(Event::ToolCallStarted {
        title: None,
        id: tool_call.id.clone(),
        name: tool_call.name.clone(),
        audit: None,
    })
    .await;

    let req = match parse_stage_package_request(tool_arguments) {
        Ok(req) => req,
        Err(error) => {
            let payload = json!({
                "status": "invalid_request",
                "error": error,
            });
            return Ok(finish_immediate_tool_result(
                runtime.machine,
                tool_call,
                tool_arguments,
                payload,
                false,
                emit,
            )
            .await);
        }
    };

    if let Some(existing) = runtime.machine.pending_confirmation() {
        tracing::warn!(
            existing_checkpoint = %existing.checkpoint_id,
            requested_checkpoint = %tool_call.id,
            "single pending confirmation rule prevented stacking duplicate package stage confirmation"
        );
        return Ok(VirtualToolOutcome::PauseTurn);
    }

    let requested_by = runtime.agent_files.agent_path().to_string();
    let staged = match runtime
        .authority
        .stage_remote_package(&req.package_ref, &requested_by)
        .await
    {
        Ok(staged) => staged,
        Err(error) => {
            let payload = json!({
                "status": "stage_failed",
                "package_ref": req.package_ref,
                "error": error,
            });
            return Ok(finish_immediate_tool_result(
                runtime.machine,
                tool_call,
                tool_arguments,
                payload,
                false,
                emit,
            )
            .await);
        }
    };

    let action_label = if staged.is_upgrade {
        "upgrade"
    } else {
        "install"
    };
    let ref_label = staged
        .package_ref
        .as_deref()
        .unwrap_or(staged.package_id.as_str());
    let version_suffix = staged
        .version
        .as_deref()
        .map(|ver| format!(" v{ver}"))
        .unwrap_or_default();
    let short_digest: String = staged.tree_sha256.chars().take(12).collect();
    let risk_note = if staged.risk_flags.is_empty() {
        String::new()
    } else {
        format!(" Risk flags: {}.", staged.risk_flags.join(", "))
    };
    let approval_effect = if staged.is_upgrade {
        "Approving commits the upgraded revision into the Package Store while preserving the package's existing Root binding (an Active or Manuals binding stays enabled for the upgraded revision on next launch)"
    } else {
        "Approving commits into the Package Store in zero-authority Catalog state"
    };
    let prompt = format!(
        "Stage verified package `{ref_label}`{version_suffix} ({action_label}, tree_sha256: `{short_digest}...`). Reason: {}. {approval_effect}; rejecting discards the staged artifact.{risk_note}",
        req.reason,
    );

    let details = append_skill_permission_hints(
        json!({
            "capability": "package_stage",
            "staged_id": staged.staged_id,
            "package_id": staged.package_id,
            "package_ref": staged.package_ref,
            "tap": staged.tap,
            "version": staged.version,
            "tree_sha256": staged.tree_sha256,
            "is_upgrade": staged.is_upgrade,
            "capability_bill": staged.capability_bill,
            "capability_diff": staged.capability_diff,
            "manual_diffs": staged.manual_diffs,
            "risk_flags": staged.risk_flags,
            "reason": req.reason,
            "prompt": prompt,
        }),
        runtime.machine.active_skills(),
    );

    let summary = if staged.is_upgrade {
        format!("Approve staged upgrade '{ref_label}'{version_suffix}?")
    } else {
        format!("Approve staged package '{ref_label}'{version_suffix}?")
    };

    let pending = PendingConfirmation {
        checkpoint_id: tool_call.id.clone(),
        checkpoint_type: PACKAGE_STAGE_CHECKPOINT_TYPE.to_string(),
        summary,
        details,
        options: vec!["approve".to_string(), "reject".to_string()],
    };

    let request_id = runtime
        .agent_files
        .write_confirmation_request(&pending)
        .await?;
    let pending_payload = json!({
        "status": "pending_confirmation",
        "request_id": request_id.clone(),
        "staged_id": staged.staged_id,
        "package_id": staged.package_id,
        "tree_sha256": staged.tree_sha256,
    });
    emit(Event::ToolCallCompleted {
        presentation: None,
        id: tool_call.id.clone(),
        name: Some(tool_call.name.clone()),
        success: Some(true),
        result_preview: tool_result_preview(&pending_payload),
        audit: None,
    })
    .await;
    runtime.machine.record_tool_call(
        &tool_call.name,
        tool_arguments.clone(),
        pending_payload,
        true,
    );
    runtime
        .machine
        .set_confirmation_for_request(request_id.clone(), pending.clone());
    super::ui_surfaces::paused(&runtime.agent_files, Some(runtime.machine)).await?;
    emit(Event::Yield {
        request_id,
        kind: YieldKind::Confirmation,
        payload: serde_json::to_value(ConfirmationYieldPayload {
            checkpoint_type: pending.checkpoint_type.clone(),
            summary: pending.summary.clone(),
            details: Some(pending.details.clone()),
            options: pending.options.clone(),
            default_option: Some("reject".to_string()),
            presentation_hints: vec![AdaptivePresentationHint::Dangerous],
        })
        .unwrap_or_else(|_| json!({})),
    })
    .await;

    Ok(VirtualToolOutcome::PauseTurn)
}

/// Resolve a human response to a `package_stage_confirmation` Yield.
///
/// Fail-closed: ONLY an explicit `"approve"` choice with no modifications commits the staged
/// package; every other choice (`"reject"`, `"allow_persistent"`, modified payload, or unknown)
/// discards the staged artifact via `reject_staged`.
pub(super) async fn resolve_package_stage_confirmation(
    runtime: &SubmissionRuntime<'_>,
    pending: &PendingConfirmation,
    choice_str: &str,
    modifications: Option<&str>,
) -> serde_json::Value {
    let staged_id = pending
        .details
        .get("staged_id")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty());
    let package_id = pending
        .details
        .get("package_id")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let expected_tree_sha256 = pending
        .details
        .get("tree_sha256")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|digest| !digest.is_empty());

    let Some(staged_id) = staged_id else {
        return json!({
            "status": "error",
            "error": "Pending package stage confirmation payload is missing staged_id.",
            "choice": choice_str,
        });
    };

    if choice_str == "approve" && modifications.is_none() {
        let Some(authority) = runtime.package_control.as_ref() else {
            return json!({
                "status": "unavailable",
                "staged_id": staged_id,
                "package_id": package_id,
                "error": "PackageControlAuthority is unavailable in this Process.",
                "choice": choice_str,
            });
        };
        match authority
            .approve_staged(staged_id, expected_tree_sha256)
            .await
        {
            Ok(committed) => json!({
                "status": "approved",
                "staged_id": committed.staged_id,
                "package_id": committed.package_id,
                "package_ref": committed.package_ref,
                "tap": committed.tap,
                "version": committed.version,
                "tree_sha256": committed.tree_sha256,
                "binding_mode": committed.binding_mode,
                "choice": choice_str,
            }),
            Err(error) => json!({
                "status": "approval_failed",
                "staged_id": staged_id,
                "package_id": package_id,
                "error": error,
                "choice": choice_str,
            }),
        }
    } else {
        let mut reject_cleanup_error = None;
        if let Some(authority) = runtime.package_control.as_ref()
            && let Err(error) = authority.reject_staged(staged_id).await
        {
            tracing::warn!(
                staged_id,
                error = %error,
                "failed to discard rejected staged package artifact"
            );
            reject_cleanup_error = Some(error);
        }
        let mut rejected = json!({
            "status": "rejected",
            "staged_id": staged_id,
            "package_id": package_id,
            "choice": choice_str,
        });
        if let Some(modifications) = modifications {
            rejected["modifications"] = serde_json::Value::String(modifications.to_string());
        }
        if let Some(cleanup_error) = reject_cleanup_error {
            rejected["cleanup_error"] = serde_json::Value::String(cleanup_error);
        }
        rejected
    }
}

/// Record deterministic skipped tool responses for trailing calls when a multi-tool batch
/// pauses on `stage_package`, ensuring no dangling unmatched tool calls remain in tape.
pub(super) async fn record_skipped_trailing_tool_calls<E, F>(
    machine: &mut AgentMachine,
    remaining: &[NormalizedToolCall],
    emit: &mut E,
) where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    for skipped in remaining {
        let skipped_payload = json!({
            "status": "skipped_due_to_package_stage",
            "error": "Skipped because preceding `stage_package` paused for user approval; retry after package staging settles.",
        });
        emit(Event::ToolCallStarted {
            title: None,
            id: skipped.id.clone(),
            name: skipped.name.clone(),
            audit: None,
        })
        .await;
        emit(Event::ToolCallCompleted {
            presentation: None,
            id: skipped.id.clone(),
            name: Some(skipped.name.clone()),
            success: Some(false),
            result_preview: tool_result_preview(&skipped_payload),
            audit: None,
        })
        .await;
        machine.record_tool_call(
            &skipped.name,
            skipped.arguments.clone(),
            skipped_payload.clone(),
            false,
        );
        machine.add_tool_message(&skipped.id, &skipped.name, skipped_payload);
    }
}

#[cfg(test)]
#[path = "package_control_tool_tests.rs"]
mod tests;

//! Read-only Project Ledger and unread workflow Inbox startup context for Root Agent.
//!
//! Loading and formatting this context is strictly read-only: it never mutates
//! `ledger.json`, never restores revoked Host Mount grants, never widens trust
//! posture, and never replays previously completed side effects.

use std::cmp::Reverse;
use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::redact_secret_tokens;

use super::async_workstreams::{AsyncWorkstreamInfo, AsyncWorkstreamStatus};
use super::project_workstreams::{
    InboxDigestEntry, InboxDigestStatus, ProjectBinding, ProjectLedger, WorkstreamPersistence,
    WorkstreamRecord, WorkstreamState, list_unread_inbox_digests, load_project_binding,
    load_project_ledger, resolve_bound_project,
};

// Independent limits keep a backlog of successful runs from evicting an
// unrelated failure. Charge the actual escaped UTF-8 representation.
const ROW_BYTES_PER_SOURCE: usize = 4096;
const MAX_ROWS_PER_SOURCE: usize = 8;
const MAX_SCOPE_PREVIEW_CHARS: usize = 240;
const MAX_INBOX_SUMMARY_PREVIEW_CHARS: usize = 320;

/// Minimal reference to an explicitly bound project's System Store workstream directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectWorkstreamStoreRef {
    pub projects_root: PathBuf,
    pub project_key: String,
    pub grant_ref: Option<String>,
}

impl ProjectWorkstreamStoreRef {
    /// Equality reference for a private path in this project. Gives no file access.
    pub fn opaque_reference(&self, value: Option<&str>) -> Option<String> {
        use sha2::{Digest, Sha256};
        let value = value.filter(|s| !s.trim().is_empty())?;
        let mut digest = Sha256::new();
        digest.update(self.project_key.as_bytes());
        digest.update([0]);
        digest.update(value.as_bytes());
        Some(format!("sha256:{}", hex::encode(digest.finalize())))
    }
}

/// Read-only Project Ledger and unread workflow Inbox snapshot loaded for Root Agent startup.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectStartupContext {
    /// Host-only identity pinned at startup. Never grant access from this path.
    pub(crate) canonical_root_path: PathBuf,
    pub store: ProjectWorkstreamStoreRef,
    pub ledger: ProjectLedger,
    pub unread_inbox: Vec<InboxDigestEntry>,
}

impl ProjectStartupContext {
    /// Construct a startup context from already-loaded read-only project state.
    pub fn new(
        projects_root: PathBuf,
        binding: &ProjectBinding,
        ledger: ProjectLedger,
        unread_inbox: Vec<InboxDigestEntry>,
    ) -> Self {
        Self {
            canonical_root_path: binding.canonical_root_path.clone(),
            store: ProjectWorkstreamStoreRef {
                projects_root,
                project_key: binding.project_key.clone(),
                grant_ref: binding.grant_ref.clone(),
            },
            ledger,
            unread_inbox,
        }
    }

    /// Load the read-only `ProjectLedger` and unread `inbox/` digests for `binding`
    /// without creating or mutating any files in System Store.
    pub fn load_read_only(projects_root: &Path, binding: &ProjectBinding) -> Result<Self> {
        let ledger = load_project_ledger(projects_root, &binding.project_key)?;
        let unread_inbox = list_unread_inbox_digests(projects_root, &binding.project_key)?;
        Ok(Self::new(
            projects_root.to_path_buf(),
            binding,
            ledger,
            unread_inbox,
        ))
    }

    /// Resolve an explicit `ProjectBinding` for `project_dir` (never inferring from Git remotes
    /// or directory names) and load its read-only `ProjectLedger` and unread `inbox/` digests.
    pub fn resolve_and_load_read_only(
        projects_root: &Path,
        project_dir: &Path,
    ) -> Result<Option<Self>> {
        let Some(binding) = resolve_bound_project(projects_root, project_dir)? else {
            return Ok(None);
        };
        Self::load_read_only(projects_root, &binding).map(Some)
    }

    /// Render the strictly read-only `<project_ledger ...>` prompt context section.
    pub fn render_read_only_context(&self) -> Option<String> {
        render_project_startup_context(self)
    }
}

/// Render a `ProjectStartupContext` as a strictly read-only Root Agent context section.
pub fn render_project_startup_context(context: &ProjectStartupContext) -> Option<String> {
    format_project_ledger_and_inbox_summary(
        &context.store.project_key,
        context.store.grant_ref.as_deref(),
        &context.ledger,
        &context.unread_inbox,
    )
}

/// Reload the read-only Project Ledger section (when configured) and append any live
/// in-instance async child workstream state so Root sees fresh progress on each turn.
pub(crate) fn render_live_project_and_async_context(
    context: Option<&ProjectStartupContext>,
    async_workstreams: &[AsyncWorkstreamInfo],
) -> Option<String> {
    let mut out = String::new();
    if let Some(ctx) = context {
        let store = &ctx.store;
        let root = &store.projects_root;
        let key = &store.project_key;
        if !matches!(load_project_binding(root, key), Ok(Some(binding))
            if binding.version == super::PROJECT_BINDING_VERSION
                && binding.canonical_root_path == ctx.canonical_root_path
                && binding.grant_ref == store.grant_ref)
        {
            return Some("Project binding unavailable or changed. Work coverage unknown. Recheck before coordinating.".into());
        }
        // A startup snapshot must not silently become the current source after a failed read.
        let ledger = load_project_ledger(root, key).ok();
        let inbox = list_unread_inbox_digests(root, key).ok();
        out = render_project(
            key,
            store.grant_ref.as_deref(),
            ledger.as_ref(),
            inbox.as_deref(),
        );
    }
    if !async_workstreams.is_empty() {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        append_async_workstreams(&mut out, async_workstreams);
    }
    (!out.is_empty()).then_some(out)
}

fn append_rows<T>(out: &mut String, rows: &[T], append: impl Fn(&mut String, &T)) {
    let mut shown = 0;
    let start = out.len();
    for row in rows {
        let before = out.len();
        append(out, row);
        if out.len() - start > ROW_BYTES_PER_SOURCE {
            out.truncate(before);
            continue;
        }
        shown += 1;
        if shown == MAX_ROWS_PER_SOURCE {
            break;
        }
    }
    if shown < rows.len() {
        let _ = writeln!(
            out,
            "Partial view. Showing {shown} of {}. Omitted {}. Inspect the owner before deciding.",
            rows.len(),
            rows.len() - shown
        );
    }
}

fn append_async_workstreams(out: &mut String, entries: &[AsyncWorkstreamInfo]) {
    // Registry snapshots are oldest first. Preserve separate ad-hoc runs,
    // but a superseded attempt must not keep an old warning alive.
    let mut names = HashSet::new();
    let mut current: Vec<_> = entries
        .iter()
        .rev()
        .filter(|e| e.stream_name.as_deref().is_none_or(|n| names.insert(n)))
        .collect();
    current.sort_by_key(|e| {
        let priority = match e.state {
            AsyncWorkstreamStatus::Failed
            | AsyncWorkstreamStatus::Paused
            | AsyncWorkstreamStatus::TimedOut
            | AsyncWorkstreamStatus::Terminated => 0,
            _ if e.merge_handoff.is_some() => 1,
            AsyncWorkstreamStatus::Running => 2,
            AsyncWorkstreamStatus::Completed | AsyncWorkstreamStatus::Cancelled => 3,
        };
        (
            priority,
            Reverse(e.finished_at_ms.unwrap_or(e.started_at_ms)),
        )
    });
    let _ = writeln!(
        out,
        "<active_async_workstreams authoritative=\"false\" count=\"{}\" superseded=\"{}\">",
        current.len(),
        entries.len() - current.len()
    );
    out.push_str("Local active and recent runs. Completed means execution ended. Verify the goal and original action output before claiming success. Use child_run_id for evidence_refs.\n");
    append_rows(out, &current, |out, entry| {
        let _ = write!(
            out,
            "<async_workstream child_run_id=\"{}\" child_pid=\"{}\" role=\"{}\" status=\"{}\"",
            escape_xml_attr(&entry.child_run_id),
            escape_xml_attr(&entry.child_pid),
            escape_xml_attr(&entry.role),
            entry.state.as_str()
        );
        if let Some(name) = &entry.stream_name {
            let _ = write!(out, " stream_name=\"{}\"", escape_xml_attr(name));
        }
        if let Some(id) = &entry.action_id {
            let _ = write!(out, " action_id=\"{}\"", escape_xml_attr(id));
        }
        if entry.merge_handoff.is_some() {
            out.push_str(" merge_handoff=\"true\"");
        }
        let body = entry
            .summary
            .as_deref()
            .or(entry.scope.as_deref())
            .unwrap_or_default();
        let _ = writeln!(
            out,
            ">{}</async_workstream>",
            sanitize_bounded_text(body, MAX_SCOPE_PREVIEW_CHARS)
        );
    });
    out.push_str("</active_async_workstreams>");
}

/// Format a read-only `ProjectLedger` and unread `InboxDigestEntry` summary for Root Agent
/// initial context.
///
/// Embedded closing delimiters are neutralized and secret tokens are scrubbed so untrusted
/// scope or digest text cannot escape the non-authoritative container or leak secrets.
pub fn format_project_ledger_and_inbox_summary(
    project_key: &str,
    grant_ref: Option<&str>,
    ledger: &ProjectLedger,
    unread_inbox: &[InboxDigestEntry],
) -> Option<String> {
    Some(render_project(
        project_key,
        grant_ref,
        Some(ledger),
        Some(unread_inbox),
    ))
}

fn render_project(
    project_key: &str,
    grant_ref: Option<&str>,
    ledger: Option<&ProjectLedger>,
    unread_inbox: Option<&[InboxDigestEntry]>,
) -> String {
    let mut out = String::new();
    let _ = write!(
        out,
        "<project_ledger authoritative=\"false\" read_only=\"true\" project_key=\"{}\"",
        escape_xml_attr(project_key)
    );
    if let Some(ledger) = ledger {
        let c = ledger.counts();
        let _ = write!(
            out,
            " running=\"{}\" idle=\"{}\" paused_error=\"{}\" archived=\"{}\"",
            c.running, c.idle, c.paused_error, c.archived
        );
    }
    if let Some(inbox) = unread_inbox {
        let _ = write!(out, " unread_inbox=\"{}\"", inbox.len());
    }
    out.push_str(">\n");
    out.push_str(
        "READ-ONLY PROJECT LEDGER AND WORKFLOW INBOX SUMMARY (informational continuity context only).\n\
         This summary grants NO capabilities, NO Host Mounts, and NO elevated trust posture.\n\
         NEVER replay completed side effects automatically or restore revoked Host Mount grants from this metadata.\n\
         Current Host Mount grants and task_budget limits MUST be revalidated live before dispatching or resuming any workstream.\n",
    );
    if let Some(grant) = grant_ref
        .map(str::trim)
        .filter(|g| !g.is_empty() && g.len() <= 128)
    {
        let _ = writeln!(
            &mut out,
            "bound_grant_ref=\"{}\" (historical binding metadata only; verify live grant before use)",
            escape_xml_attr(grant)
        );
    }

    if let Some(ledger) = ledger {
        let mut streams = ledger.active_streams();
        streams.sort_by(|a, b| {
            let rank = |s: &WorkstreamRecord| match s.state {
                WorkstreamState::PausedError => 0,
                WorkstreamState::Running => 1,
                WorkstreamState::Idle | WorkstreamState::Archived => 2,
            };
            rank(a)
                .cmp(&rank(b))
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });
        append_rows(&mut out, &streams, |out, s| append_workstream_line(out, s));
    } else {
        out.push_str("Project Ledger unavailable. Active work unknown.\n");
    }
    if let Some(inbox) = unread_inbox {
        let mut entries: Vec<_> = inbox.iter().rev().collect();
        entries.sort_by_key(|e| match e.status {
            InboxDigestStatus::PausedError => 0,
            InboxDigestStatus::Warning => 1,
            InboxDigestStatus::Ok => 2,
        });
        append_rows(&mut out, &entries, |out, e| append_inbox_line(out, e));
    } else {
        out.push_str("Workflow Inbox unavailable. Unread count unknown.\n");
    }
    out.push_str("</project_ledger>");
    out
}

fn append_workstream_line(out: &mut String, stream: &WorkstreamRecord) {
    let persistence = match stream.persistence {
        WorkstreamPersistence::Persistent => "persistent",
        WorkstreamPersistence::OneOff => "one_off",
    };
    let state = match stream.state {
        WorkstreamState::Running => "running",
        WorkstreamState::Idle => "idle",
        WorkstreamState::Archived => "archived",
        WorkstreamState::PausedError => "paused_error",
    };
    let scope = sanitize_bounded_text(&stream.scope, MAX_SCOPE_PREVIEW_CHARS);
    let _ = write!(
        out,
        "<workstream name=\"{}\" persistence=\"{persistence}\" state=\"{state}\" has_checkpoint=\"{}\"",
        escape_xml_attr(&stream.name),
        stream.last_checkpoint_ref.is_some(),
    );
    if let Some(model) = stream.model_override.as_deref() {
        let _ = write!(out, " model_override=\"{}\"", escape_xml_attr(model));
    }
    let _ = writeln!(out, ">{scope}</workstream>");
}

fn append_inbox_line(out: &mut String, entry: &InboxDigestEntry) {
    let status = match entry.status {
        InboxDigestStatus::Ok => "ok",
        InboxDigestStatus::Warning => "warning",
        InboxDigestStatus::PausedError => "paused_error",
    };
    let summary = sanitize_bounded_text(&entry.summary, MAX_INBOX_SUMMARY_PREVIEW_CHARS);
    let _ = write!(
        out,
        "<inbox_entry run_id=\"{}\" workflow_id=\"{}\" status=\"{status}\" created_at=\"{}\"",
        escape_xml_attr(&entry.run_id),
        escape_xml_attr(&entry.workflow_id),
        escape_xml_attr(&entry.created_at),
    );
    if let Some(stream_name) = entry.stream_name.as_deref() {
        let _ = write!(out, " stream_name=\"{}\"", escape_xml_attr(stream_name));
    }
    let _ = writeln!(out, ">{summary}</inbox_entry>");
}

fn sanitize_bounded_text(raw: &str, max_chars: usize) -> String {
    let scrubbed = redact_secret_tokens(raw.trim());
    let mut chars = scrubbed.trim().chars();
    let mut body = chars.by_ref().take(max_chars).collect::<String>();
    if chars.next().is_some() {
        body.push('…');
    }
    body.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn escape_xml_attr(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
#[path = "project_startup_tests.rs"]
mod tests;

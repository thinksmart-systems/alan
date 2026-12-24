//! Persisted coarse-grained `context_tainted` continuity state for Agent Machine.
//!
//! Tracks whether the current Agent Machine continuity context has ingested untrusted
//! external content (web fetches, `/mnt/browser`, `/mnt/github`, `/mnt/gdrive`,
//! third-party MCP responses, or outputs from a tainted Subagent). State persists
//! across checkpoints and rollout recovery and clears only on a fresh clean context
//! (`/new` / `Op::ResetSession`) or an explicit human taint-reset control action.

use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::AgentMachine;
use crate::rollout::{EventRecord, RolloutItem, RolloutRecorder};

/// Rollout event type recording durable context-taint state transitions.
pub(crate) const CONTEXT_TAINT_EVENT_TYPE: &str = "context_taint_v1";

/// Maximum distinct provenance entries retained per continuity context.
const MAX_TAINT_PROVENANCE_ENTRIES: usize = 16;

/// Maximum UTF-8 scalar count retained for one logical taint source label.
const MAX_TAINT_SOURCE_CHARS: usize = 160;

/// Coarse origin class for untrusted external content ingested into a continuity context.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaintSourceKind {
    /// Web fetch or remote HTTP/network response ingested into context.
    WebFetch,
    /// Content read from `/mnt/browser` or a browser tool.
    BrowserMount,
    /// External issue, PR, comment, or feed content read from `/mnt/github` or GitHub CLI.
    GithubMount,
    /// External document or listing read from `/mnt/gdrive`.
    GdriveMount,
    /// Response from a third-party MCP server (`mcp_*` tool or `/mnt/mcp/...`).
    ThirdPartyMcp,
    /// Output returned from a Subagent or delegated child whose own context was tainted.
    TaintedSubagent,
    /// Taint inherited at launch from a tainted parent Agent Process.
    InheritedParent,
}

impl TaintSourceKind {
    /// Compact machine-readable label used in provenance summaries and audit payloads.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WebFetch => "web_fetch",
            Self::BrowserMount => "browser_mount",
            Self::GithubMount => "github_mount",
            Self::GdriveMount => "gdrive_mount",
            Self::ThirdPartyMcp => "third_party_mcp",
            Self::TaintedSubagent => "tainted_subagent",
            Self::InheritedParent => "inherited_parent",
        }
    }
}

/// Compact provenance record naming one logical source that tainted a context.
///
/// Sources always hold logical identifiers (tool name, namespace mount path, or
/// child role/stream), never raw Host OS paths or secret tokens.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaintProvenance {
    /// Coarse source category.
    pub kind: TaintSourceKind,
    /// Bounded logical identifier describing the untrusted source.
    pub source: String,
}

impl TaintProvenance {
    /// Construct a sanitized, bounded provenance entry.
    pub fn new(kind: TaintSourceKind, source: impl AsRef<str>) -> Self {
        Self {
            kind,
            source: sanitize_source_label(source.as_ref()),
        }
    }

    /// Construct provenance describing output returned from a tainted Subagent.
    pub fn tainted_subagent(subagent_label: &str, child_provenance: &[TaintProvenance]) -> Self {
        let label = sanitize_source_label(subagent_label);
        let label = if label.is_empty() {
            "subagent".to_string()
        } else {
            label
        };
        let source = if child_provenance.is_empty() {
            label
        } else {
            let nested = child_provenance
                .iter()
                .take(2)
                .map(|entry| format!("{}:{}", entry.kind.as_str(), entry.source))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{label} ({nested})")
        };
        Self::new(TaintSourceKind::TaintedSubagent, source)
    }

    /// Construct provenance describing taint inherited from a tainted parent Process.
    pub fn inherited_from_parent(parent_summary: &str) -> Self {
        let summary = sanitize_source_label(parent_summary);
        let source = if summary.is_empty() {
            "tainted parent context".to_string()
        } else {
            format!("parent ({summary})")
        };
        Self::new(TaintSourceKind::InheritedParent, source)
    }

    /// Render one compact human-readable provenance item.
    pub fn render_label(&self) -> String {
        if self.source.is_empty() {
            self.kind.as_str().to_string()
        } else {
            format!("{} ({})", self.kind.as_str(), self.source)
        }
    }

    /// Decode persisted child taint provenance and optional `child_agent_path` from a durable
    /// `agent_action_v1` `result` JSON payload during rollout recovery.
    pub(crate) fn from_action_result_json(result: &str) -> Option<(Self, Option<String>)> {
        let value = serde_json::from_str::<serde_json::Value>(result).ok()?;
        let provenance =
            serde_json::from_value::<Self>(value.get("taint_provenance")?.clone()).ok()?;
        let child_agent_path = value
            .get("child_agent_path")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        Some((provenance, child_agent_path))
    }
}

/// Persisted coarse-grained taint state for one Agent Machine continuity context.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextTaintState {
    /// Whether this continuity context has ingested untrusted external content.
    pub context_tainted: bool,
    /// Bounded ordered list of compact provenance entries explaining why the context is tainted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provenance: Vec<TaintProvenance>,
}

impl ContextTaintState {
    /// Returns `true` when this continuity context is tainted.
    pub const fn is_tainted(&self) -> bool {
        self.context_tainted
    }

    /// Returns recorded provenance entries in ingestion order.
    pub fn provenance(&self) -> &[TaintProvenance] {
        &self.provenance
    }

    /// Record a taint provenance entry. Returns `true` if taint state or provenance changed.
    pub fn record_provenance(&mut self, entry: TaintProvenance) -> bool {
        let was_tainted = self.context_tainted;
        self.context_tainted = true;
        let normalized = TaintProvenance::new(entry.kind, entry.source);
        if self.provenance.contains(&normalized) {
            return !was_tainted;
        }
        if self.provenance.len() < MAX_TAINT_PROVENANCE_ENTRIES {
            self.provenance.push(normalized);
            return true;
        }
        !was_tainted
    }

    /// Merge another tainted state into this one. Returns `true` if anything changed.
    pub fn merge(&mut self, other: &Self) -> bool {
        if !other.context_tainted {
            return false;
        }
        let mut changed = !self.context_tainted;
        self.context_tainted = true;
        for entry in &other.provenance {
            changed |= self.record_provenance(entry.clone());
        }
        changed
    }

    /// Clear taint state. Returns `true` if the context was previously tainted.
    pub fn clear(&mut self) -> bool {
        let was_tainted = self.context_tainted || !self.provenance.is_empty();
        self.context_tainted = false;
        self.provenance.clear();
        was_tainted
    }

    /// Compact human-readable provenance summary for confirmation prompts and audit records.
    pub fn provenance_summary(&self) -> String {
        if !self.context_tainted {
            return "clean".to_string();
        }
        if self.provenance.is_empty() {
            return "untrusted external content".to_string();
        }
        let rendered: Vec<String> = self
            .provenance
            .iter()
            .take(3)
            .map(TaintProvenance::render_label)
            .collect();
        if self.provenance.len() > 3 {
            format!(
                "{}, +{} more",
                rendered.join(", "),
                self.provenance.len() - 3
            )
        } else {
            rendered.join(", ")
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum ContextTaintEventPayload {
    Taint {
        context_tainted: bool,
        provenance: TaintProvenance,
    },
    Reset {
        context_tainted: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

impl AgentMachine {
    /// Whether this Agent Machine's continuity context is currently tainted.
    pub(crate) const fn is_context_tainted(&self) -> bool {
        self.context_taint.is_tainted()
    }

    /// Inspect this Agent Machine's continuity taint state and provenance.
    pub(crate) const fn context_taint(&self) -> &ContextTaintState {
        &self.context_taint
    }

    /// Mark this continuity context tainted and enqueue a durable `context_taint_v1` event.
    ///
    /// Returns `true` when the context transitioned from clean to tainted or added new
    /// provenance metadata.
    pub(crate) fn mark_context_tainted(&mut self, provenance: TaintProvenance) -> bool {
        let normalized = TaintProvenance::new(provenance.kind, provenance.source);
        if !self.context_taint.record_provenance(normalized.clone()) {
            return false;
        }
        self.record_event(
            CONTEXT_TAINT_EVENT_TYPE,
            json!({
                "action": "taint",
                "context_tainted": true,
                "provenance": normalized,
            }),
        );
        debug_assert!(
            self.context_taint.is_tainted(),
            "marking context tainted must leave context_tainted=true"
        );
        true
    }

    /// Mark this continuity context tainted and flush durable rollout storage when state changed.
    pub(crate) async fn mark_context_tainted_durable(
        &mut self,
        provenance: TaintProvenance,
    ) -> bool {
        let changed = self.mark_context_tainted(provenance);
        if changed && let Err(error) = self.flush_recorder().await {
            tracing::warn!(%error, "Failed to flush context taint event to rollout");
        }
        changed
    }

    /// Apply taint inherited from a tainted parent Process durably at startup/resume.
    pub(crate) async fn apply_inherited_taint_durable(
        &mut self,
        inherited: Option<ContextTaintState>,
    ) {
        let Some(state) = inherited.filter(ContextTaintState::is_tainted) else {
            return;
        };
        for provenance in state.provenance {
            self.mark_context_tainted_durable(provenance).await;
        }
    }

    /// Explicitly clear `context_tainted` (human control action only) and enqueue a durable reset event.
    pub(crate) fn reset_context_taint(&mut self, reason: &str) -> bool {
        let cleared = self.context_taint.clear();
        if !cleared {
            return false;
        }
        self.record_event(
            CONTEXT_TAINT_EVENT_TYPE,
            json!({
                "action": "reset",
                "context_tainted": false,
                "reason": sanitize_source_label(reason),
            }),
        );
        debug_assert!(
            !self.context_taint.is_tainted() && self.context_taint.provenance().is_empty(),
            "resetting context taint must leave context clean with empty provenance"
        );
        true
    }

    /// Explicitly clear `context_tainted` and flush durable rollout storage when state changed.
    pub(crate) async fn reset_context_taint_durable(&mut self, reason: &str) -> bool {
        let cleared = self.reset_context_taint(reason);
        if cleared && let Err(error) = self.flush_recorder().await {
            tracing::warn!(%error, "Failed to flush context taint reset event to rollout");
        }
        cleared
    }
}

/// Replay `context_taint_v1` events from a rollout in chronological order.
pub(crate) fn recover(events: &[EventRecord]) -> Result<ContextTaintState> {
    let mut state = ContextTaintState::default();
    for event in events
        .iter()
        .filter(|event| event.event_type == CONTEXT_TAINT_EVENT_TYPE)
    {
        let payload: ContextTaintEventPayload = serde_json::from_value(event.payload.clone())
            .context("invalid context_taint_v1 event record")?;
        match payload {
            ContextTaintEventPayload::Taint {
                context_tainted,
                provenance,
            } => {
                ensure!(
                    context_tainted,
                    "context_taint_v1 taint event must set context_tainted=true"
                );
                state.record_provenance(provenance);
            }
            ContextTaintEventPayload::Reset {
                context_tainted, ..
            } => {
                ensure!(
                    !context_tainted,
                    "context_taint_v1 reset event must set context_tainted=false"
                );
                state.clear();
            }
        }
    }
    Ok(state)
}

/// Recover [`ContextTaintState`] from loaded rollout items.
pub(crate) fn recover_from_rollout_items(items: &[RolloutItem]) -> Result<ContextTaintState> {
    let events: Vec<EventRecord> = items
        .iter()
        .filter_map(|item| match item {
            RolloutItem::Event(event) if event.event_type == CONTEXT_TAINT_EVENT_TYPE => {
                Some(event.clone())
            }
            _ => None,
        })
        .collect();
    recover(&events)
}

/// Load a child or checkpoint rollout file from disk and recover its [`ContextTaintState`].
pub(crate) async fn read_from_rollout_path(path: &Path) -> Option<ContextTaintState> {
    let path_buf = path.to_path_buf();
    let items = RolloutRecorder::load_history(&path_buf).await.ok()?;
    recover_from_rollout_items(&items).ok()
}

fn sanitize_source_label(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= MAX_TAINT_SOURCE_CHARS {
        return collapsed;
    }
    let mut truncated: String = collapsed
        .chars()
        .take(MAX_TAINT_SOURCE_CHARS.saturating_sub(3))
        .collect();
    truncated.push_str("...");
    truncated
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn taint_event(kind: TaintSourceKind, source: &str) -> EventRecord {
        EventRecord {
            event_type: CONTEXT_TAINT_EVENT_TYPE.into(),
            payload: json!({
                "action": "taint",
                "context_tainted": true,
                "provenance": TaintProvenance::new(kind, source),
            }),
            timestamp: String::new(),
        }
    }

    fn reset_event(reason: &str) -> EventRecord {
        EventRecord {
            event_type: CONTEXT_TAINT_EVENT_TYPE.into(),
            payload: json!({
                "action": "reset",
                "context_tainted": false,
                "reason": reason,
            }),
            timestamp: String::new(),
        }
    }

    #[test]
    fn provenance_deduplicates_bounds_and_summarizes_compactly() {
        let mut state = ContextTaintState::default();
        assert!(!state.is_tainted());
        assert_eq!(state.provenance_summary(), "clean");

        let first = TaintProvenance::new(TaintSourceKind::GithubMount, "/mnt/github/issues/42");
        assert!(state.record_provenance(first.clone()));
        assert!(!state.record_provenance(first));
        assert!(state.is_tainted());
        assert_eq!(state.provenance().len(), 1);

        for idx in 0..(MAX_TAINT_PROVENANCE_ENTRIES + 5) {
            state.record_provenance(TaintProvenance::new(
                TaintSourceKind::WebFetch,
                format!("https://example.test/{idx}"),
            ));
        }
        assert_eq!(state.provenance().len(), MAX_TAINT_PROVENANCE_ENTRIES);
        assert!(state.provenance_summary().contains("+13 more"));
    }

    #[test]
    fn recovery_replays_taint_reset_and_retaint_in_order() {
        let recovered = recover(&[
            taint_event(TaintSourceKind::WebFetch, "https://untrusted.example"),
            reset_event("explicit_human_reset"),
            taint_event(TaintSourceKind::ThirdPartyMcp, "mcp_slack_list"),
        ])
        .unwrap();

        assert!(recovered.is_tainted());
        assert_eq!(
            recovered.provenance(),
            &[TaintProvenance::new(
                TaintSourceKind::ThirdPartyMcp,
                "mcp_slack_list"
            )]
        );

        let cleared = recover(&[
            taint_event(TaintSourceKind::BrowserMount, "/mnt/browser/snapshot"),
            reset_event("explicit_human_reset"),
        ])
        .unwrap();
        assert!(!cleared.is_tainted());
        assert!(cleared.provenance().is_empty());
    }

    #[test]
    fn recovery_rejects_malformed_taint_event() {
        let invalid = EventRecord {
            event_type: CONTEXT_TAINT_EVENT_TYPE.into(),
            payload: json!({
                "action": "taint",
                "context_tainted": false,
                "provenance": { "kind": "web_fetch", "source": "https://example.test" }
            }),
            timestamp: String::new(),
        };
        assert!(recover(&[invalid]).is_err());
    }

    #[tokio::test]
    async fn context_taint_persists_across_rollout_recovery_and_explicit_reset() {
        let dir = TempDir::new().unwrap();
        let mut machine =
            AgentMachine::new_with_recorder_in_dir("/proc/1", "test-model", dir.path())
                .await
                .unwrap();
        let rollout_path = machine.rollout_path().unwrap().clone();

        assert!(
            machine
                .mark_context_tainted_durable(TaintProvenance::new(
                    TaintSourceKind::GithubMount,
                    "/mnt/github/repos/org/repo/issues/9/body.md",
                ))
                .await
        );
        machine.add_user_message("summarize issue 9");
        machine.add_assistant_message("summary", None);
        // Compaction and rollback must not clear context taint.
        machine.compact_tape("summary".to_string(), 1);
        let _ = machine.rollback_last_turns(1);
        assert!(machine.is_context_tainted());
        machine.flush().await;

        let mut recovered = AgentMachine::load_from_rollout_in_dir(
            &rollout_path,
            "/proc/2",
            "test-model",
            dir.path(),
        )
        .await
        .unwrap();
        assert!(recovered.is_context_tainted());
        assert_eq!(recovered.context_taint().provenance().len(), 1);
        assert_eq!(
            recovered.context_taint().provenance()[0].kind,
            TaintSourceKind::GithubMount
        );

        // Explicit human reset clears taint and persists across subsequent recovery.
        assert!(
            recovered
                .reset_context_taint_durable("explicit_human_reset")
                .await
        );
        assert!(!recovered.is_context_tainted());
        let recovered_path = recovered.rollout_path().unwrap().clone();
        recovered.flush().await;

        let after_reset = AgentMachine::load_from_rollout_in_dir(
            &recovered_path,
            "/proc/3",
            "test-model",
            dir.path(),
        )
        .await
        .unwrap();
        assert!(!after_reset.is_context_tainted());
        assert!(after_reset.context_taint().provenance().is_empty());
    }
}

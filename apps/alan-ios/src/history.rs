//! Explicit Root history over the already attached client namespace. A catalog
//! row identifies a rollout, never the Process of an arbitrary live Agent.

use std::{fmt, time::Duration};

pub use alan_agent_protocol::HistoryCoverage;
use alan_agent_protocol::{
    UI_SURFACE_VERSION, UiActivitySnapshot, UiActivityState, UiQueueSnapshot,
};
use alan_ap::ErrorCode;
use alan_shell::Shell;
use anyhow::{Result, anyhow, ensure};
use serde::Deserialize;
use tokio::time::{sleep, timeout};

const CATALOG: &str = "/agent/history/catalog";
const CONTROL: &str = "/agent/history/ctl";
const ROOT_PID: &str = "/mnt/service-manager/units/root-agent/pid";
const BOOT: &str = "/proc/host/boot_id";
const READ_LIMIT: Duration = Duration::from_secs(6);
const BUSY: &str = "Cannot verify an idle Root. Finish pending work on the workstation first.";
const CHANGED: &str = "Session history changed. Refresh it before switching.";

/// A bounded preview. The Host scopes and redacts the prompt snippet.
#[derive(Clone, Deserialize, PartialEq, Eq)]
pub struct HistoryEntry {
    pub rollout_id: String,
    pub goal_snippet: String,
    pub updated_at: String,
    pub turn_count: usize,
    pub last_status: String,
    pub live: Option<bool>,
    pub has_pending_checkpoint: bool,
    pub has_unknown_effects: bool,
    pub corrupt_lines: usize,
    file_name: Option<String>,
    project_fingerprint: Option<String>,
    project_cwd: Option<String>,
}

impl fmt::Debug for HistoryEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HistoryEntry")
            .field("live", &self.live)
            .field("turn_count", &self.turn_count)
            .finish_non_exhaustive()
    }
}

/// Scope and Process binding are kept private and never rendered.
#[derive(Clone, Default, Deserialize, PartialEq, Eq)]
pub struct HistoryCatalog {
    #[serde(default)]
    pub coverage: HistoryCoverage,
    pub current_rollout_id: Option<String>,
    resumed_from_rollout_id: Option<String>,
    pub entries: Vec<HistoryEntry>,
    active_project_fingerprint: Option<String>,
    active_project_cwd: Option<String>,
    #[serde(skip)]
    root: Option<(String, u64)>,
}

impl fmt::Debug for HistoryCatalog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HistoryCatalog")
            .field("coverage", &self.coverage)
            .field("rows", &self.entries.len())
            .finish_non_exhaustive()
    }
}

/// An acknowledgement only queues a Root switch. Never retry the write
/// automatically, even when the first reply was lost.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResumeOutcome {
    Confirmed { boot_id: String, pid: u64 },
    RootChanged,
    Unconfirmed,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id == id.trim()
        && id.chars().count() <= 200
        && !id.contains(['/', '\\'])
        && !id.chars().any(char::is_control)
}

impl HistoryCatalog {
    fn same_scope(&self, other: &Self) -> bool {
        self.active_project_fingerprint == other.active_project_fingerprint
            && self.active_project_cwd == other.active_project_cwd
    }

    fn in_scope(&self, row: &HistoryEntry) -> bool {
        if let Some(fp) = &self.active_project_fingerprint {
            return !fp.trim().is_empty() && row.project_fingerprint.as_ref() == Some(fp);
        }
        let Some((scope, path)) = self
            .active_project_cwd
            .as_deref()
            .zip(row.project_cwd.as_deref())
        else {
            return false;
        };
        row.project_fingerprint.is_none()
            && scope.starts_with('/')
            && !path.split('/').any(|s| matches!(s, "." | ".."))
            && (path == scope || (scope != "/" && std::path::Path::new(path).starts_with(scope)))
    }

    // The Host accepts either the metadata ID or a file stem. A partial
    // catalog can hide a conflicting ID, including a deduplicated row.
    fn unique(&self, id: &str) -> Option<&HistoryEntry> {
        let mut matches = self.entries.iter().filter(|row| {
            row.rollout_id == id
                || row
                    .file_name
                    .as_deref()
                    .and_then(|n| n.strip_suffix(".jsonl"))
                    == Some(id)
        });
        let row = matches.next()?;
        (matches.next().is_none() && row.rollout_id == id).then_some(row)
    }

    /// Eligibility for opening confirmation. Rechecked against a new catalog at dispatch.
    pub fn can_resume(&self, id: &str) -> bool {
        self.coverage == HistoryCoverage::Complete
            && self.root.is_some()
            && valid_id(id)
            && self.current_rollout_id.as_deref() != Some(id)
            && self.unique(id).is_some_and(|row| {
                row.live == Some(false)
                    && row.corrupt_lines == 0
                    && !row.has_pending_checkpoint
                    && !row.has_unknown_effects
                    && self.in_scope(row)
            })
    }
}

async fn bytes(shell: &Shell, path: &str, limit: u64) -> Result<Vec<u8>> {
    shell
        .read_range_bounded(path, 0, None, limit, READ_LIMIT)
        .await
        .map_err(|_| anyhow!("Cannot read session history from this workstation."))
}

async fn identity(shell: &Shell) -> Result<(String, u64)> {
    let (boot, pid) = tokio::try_join!(bytes(shell, BOOT, 128), bytes(shell, ROOT_PID, 32))?;
    let boot = std::str::from_utf8(&boot)?.trim();
    let pid = std::str::from_utf8(&pid)?.trim().parse::<u64>()?;
    ensure!(!boot.is_empty() && pid > 0, "Root identity unavailable.");
    Ok((boot.to_owned(), pid))
}

/// Read only the scoped catalog. No transcript, shared query filter or control write.
pub async fn read_history(shell: &Shell) -> Result<HistoryCatalog> {
    let (raw, root) = tokio::join!(bytes(shell, CATALOG, 128 * 1024), identity(shell));
    let mut catalog: HistoryCatalog = serde_json::from_slice(&raw?)
        .map_err(|_| anyhow!("Invalid workstation history catalog."))?;
    ensure!(
        catalog.entries.len() <= 64,
        "History catalog exceeds its limit."
    );
    catalog.root = root.ok();
    if matches!(
        catalog.coverage,
        HistoryCoverage::Disabled | HistoryCoverage::Unavailable
    ) {
        catalog.entries.clear();
        return Ok(catalog);
    }
    let rows = std::mem::take(&mut catalog.entries);
    for mut row in rows {
        if !catalog.in_scope(&row)
            || !valid_id(&row.rollout_id)
            || row.updated_at.len() > 64
            || row.updated_at.chars().any(char::is_control)
            || row.last_status.len() > 64
            || row.last_status.chars().any(char::is_control)
        {
            if catalog.coverage == HistoryCoverage::Complete {
                catalog.coverage = HistoryCoverage::Partial;
            }
            continue;
        }
        row.goal_snippet = row
            .goal_snippet
            .chars()
            .filter(|c| !c.is_control())
            .take(140)
            .collect();
        catalog.entries.push(row);
    }
    Ok(catalog)
}

async fn idle(shell: &Shell, root: u64) -> Result<()> {
    let agent = format!("/agent/{root}");
    let children = format!("{agent}/children");
    let requests = format!("{agent}/requests");
    let (children, requests) = tokio::join!(
        shell.ls_bounded(&children, 1, 128),
        shell.ls_bounded(&requests, 66, 8192)
    );
    ensure!(children.is_ok_and(|list| list.is_empty()), BUSY);
    for id in requests.map_err(|_| anyhow!(BUSY))? {
        if matches!(id.as_str(), "clone" | "events") {
            continue;
        }
        ensure!(valid_id(&id) && !matches!(id.as_str(), "." | ".."), BUSY);
        let status = bytes(shell, &format!("{agent}/requests/{id}/status"), 64).await?;
        ensure!(
            matches!(
                std::str::from_utf8(&status)?.trim(),
                "answered" | "closed" | "cancelled"
            ),
            BUSY
        );
    }
    let activity = format!("{agent}/machine/ui/activity");
    let queue = format!("{agent}/machine/ui/queue");
    let (activity, queue) =
        tokio::try_join!(bytes(shell, &activity, 8192), bytes(shell, &queue, 16384))?;
    let a: UiActivitySnapshot = serde_json::from_slice(&activity).map_err(|_| anyhow!(BUSY))?;
    let q: UiQueueSnapshot = serde_json::from_slice(&queue).map_err(|_| anyhow!(BUSY))?;
    ensure!(
        a.version == UI_SURFACE_VERSION
            && a.state == UiActivityState::Idle
            && a.waiting_submission_ids.is_empty()
            && q.is_valid()
            && q.known
            && !q.paused
            && !q.deferred
            && q.pending_submission_ids.is_empty()
            && q.active_submission_ids.is_empty()
            && q.uncertain_submission_ids.is_empty(),
        BUSY
    );
    Ok(())
}

/// Check a previous request without writing. An unchanged PID, another boot,
/// or a target selected before a replacement Root is ready proves nothing.
pub async fn verify_resume(shell: &Shell, catalog: &HistoryCatalog, id: &str) -> Result<bool> {
    Ok(matches!(
        observe_resume(shell, catalog, id).await?,
        ResumeOutcome::Confirmed { .. }
    ))
}

pub(crate) async fn observe_resume(
    shell: &Shell,
    catalog: &HistoryCatalog,
    id: &str,
) -> Result<ResumeOutcome> {
    ensure!(catalog.can_resume(id), CHANGED);
    let (old_boot, old_pid) = catalog.root.as_ref().ok_or_else(|| anyhow!(CHANGED))?;
    // Catalog reads can cause a bounded rollout scan. Only scan after handoff.
    let root = identity(shell).await?;
    if old_boot != &root.0 || *old_pid == root.1 {
        return Ok(ResumeOutcome::Unconfirmed);
    }
    let next = read_history(shell).await?;
    let Some(current) = next.current_rollout_id.as_deref() else {
        return Ok(ResumeOutcome::Unconfirmed);
    };
    if next.root.as_ref() != Some(&root)
        || !catalog.same_scope(&next)
        || !next
            .unique(current)
            .is_some_and(|row| row.live == Some(true))
    {
        return Ok(ResumeOutcome::Unconfirmed);
    }
    let path = format!("/agent/{}/machine/ui/activity", root.1);
    let activity: UiActivitySnapshot =
        serde_json::from_slice(&bytes(shell, &path, 8192).await?).map_err(|_| anyhow!(CHANGED))?;
    if activity.version != UI_SURFACE_VERSION || Some(identity(shell).await?) != next.root {
        return Ok(ResumeOutcome::Unconfirmed);
    }
    // Recovery creates a new recorder. A matching prompt, turn count or PID
    // change alone cannot establish which saved session was copied.
    let linked = next.coverage == HistoryCoverage::Complete
        && next.resumed_from_rollout_id.as_deref() == Some(id)
        && current != id
        && !catalog.entries.iter().any(|row| row.rollout_id == current)
        && catalog
            .unique(id)
            .zip(next.unique(id))
            .is_some_and(|(old, src)| src.file_name == old.file_name && src.live == Some(false));
    Ok(if linked {
        ResumeOutcome::Confirmed {
            boot_id: root.0,
            pid: root.1,
        }
    } else {
        ResumeOutcome::RootChanged
    })
}

/// Invoke only after confirmation to replace the shared Root. The Host
/// revalidates the target file but offers no atomic expected-Root condition.
pub async fn resume_confirmed(
    shell: &Shell,
    catalog: &HistoryCatalog,
    id: &str,
) -> Result<ResumeOutcome> {
    ensure!(catalog.can_resume(id), CHANGED);
    let root = catalog.root.as_ref().ok_or_else(|| anyhow!(CHANGED))?;
    let latest = read_history(shell).await?;
    ensure!(
        latest.root == catalog.root
            && catalog.same_scope(&latest)
            && catalog.current_rollout_id == latest.current_rollout_id
            && latest.can_resume(id)
            && catalog.unique(id) == latest.unique(id),
        CHANGED
    );
    timeout(READ_LIMIT, idle(shell, root.1))
        .await
        .map_err(|_| anyhow!(BUSY))??;
    ensure!(&identity(shell).await? == root, CHANGED);

    if let Ok(Err(
        ErrorCode::NoAccess | ErrorCode::NotFound | ErrorCode::BadRequest | ErrorCode::Unsupported,
    )) = timeout(
        READ_LIMIT,
        shell.write(CONTROL, format!("resume {id}").as_bytes()),
    )
    .await
    {
        anyhow::bail!("The workstation declined the session switch. Refresh history.");
    }
    let observe = async {
        loop {
            sleep(Duration::from_millis(400)).await;
            if let Ok(outcome @ (ResumeOutcome::Confirmed { .. } | ResumeOutcome::RootChanged)) =
                observe_resume(shell, catalog, id).await
            {
                return outcome;
            }
        }
    };
    Ok(timeout(READ_LIMIT, observe)
        .await
        .unwrap_or(ResumeOutcome::Unconfirmed))
}

#[cfg(test)]
#[path = "history_tests.rs"]
mod tests;

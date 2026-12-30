//! Plain-file client-local workspace restore snapshot (`gui-session/`) and
//! `aP`-sourced `/agent/history/catalog` continuity reader.
//!
//! Runtime truth stays in Alan's rollouts and checkpoints; this module only
//! stores discardable UI pointers and raw UTF-8 unsent drafts as plain files
//! beside `gui-prefs.json` (zero companion database).

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use alan_shell::Shell;
use serde::{Deserialize, Serialize};

pub(crate) const SNAPSHOT_VERSION: u32 = 1;

/// Live continuity fields read over `aP` from `/agent/history/catalog` and `/mnt/host-mount/grants`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct HistoryContinuity {
    pub session_scope: Option<String>,
    pub source_rollout_id: Option<String>,
    pub current_rollout_id: Option<String>,
    pub ephemeral: bool,
    pub grant_ids: Vec<String>,
}

#[derive(Deserialize)]
struct CatalogProjection {
    #[serde(default)]
    current_rollout_id: Option<String>,
    #[serde(default)]
    ephemeral: bool,
}

/// Parse `current_rollout_id` and `ephemeral` from `/agent/history/catalog` JSON.
pub(crate) fn parse_history_catalog(bytes: &[u8]) -> Option<HistoryContinuity> {
    let parsed: CatalogProjection = serde_json::from_slice(bytes).ok()?;
    let current_rollout_id = parsed
        .current_rollout_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    Some(HistoryContinuity {
        session_scope: None,
        source_rollout_id: None,
        current_rollout_id,
        ephemeral: parsed.ephemeral,
        grant_ids: Vec::new(),
    })
}

/// Read active Host Mount grant IDs (raw identifiers, never display labels) over `aP`.
pub(crate) async fn read_active_grant_ids(shell: &Shell) -> Vec<String> {
    let Ok(ids) = shell.ls("/mnt/host-mount/grants").await else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for id in ids.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let path = format!("/mnt/host-mount/grants/{id}/record");
        let Ok(bytes) = shell.cat(&path).await else {
            continue;
        };
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            continue;
        };
        if v.get("active").and_then(serde_json::Value::as_bool) == Some(false) {
            continue;
        }
        out.push(id.to_string());
    }
    out
}

#[derive(Deserialize)]
pub(crate) struct SessionReceipt {
    boot_id: String,
    pid: u64,
    pub active_project_fingerprint: String,
    pub current_rollout_id: String,
    pub source_rollout_id: Option<String>,
}

impl SessionReceipt {
    pub fn matches(&self, boot: &str, agent: &str) -> bool {
        self.boot_id == boot
            && agent == format!("/agent/{}", self.pid)
            && self.active_project_fingerprint.starts_with("bound-")
            && !self.current_rollout_id.is_empty()
    }
}

pub(crate) async fn read_history_continuity(
    session: &crate::client::Session,
    agent: &str,
    root: bool,
) -> Option<HistoryContinuity> {
    let shell = &session.shell;
    if !root {
        let bytes = shell
            .cat(&format!("{agent}/machine/ui/recovery"))
            .await
            .ok()?;
        let receipt: SessionReceipt = serde_json::from_slice(&bytes).ok()?;
        return receipt
            .matches(&session.boot_id, agent)
            .then_some(HistoryContinuity {
                session_scope: Some(receipt.active_project_fingerprint),
                source_rollout_id: receipt
                    .source_rollout_id
                    .filter(|id| !id.trim().is_empty() && id != &receipt.current_rollout_id),
                current_rollout_id: Some(receipt.current_rollout_id),
                ..Default::default()
            });
    }
    let bytes = shell.cat(crate::desktop::HISTORY).await.ok()?;
    let mut continuity = parse_history_catalog(&bytes)?;
    continuity.grant_ids = read_active_grant_ids(shell).await;
    Some(continuity)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionStateFile {
    pub version: u32,
    pub saved_at_unix: u64,
    pub clean_shutdown: bool,
    pub focused_slot: Option<String>,
    pub slot_order: Vec<String>,
    #[serde(default)]
    pub layout: RestoreLayout,
}

/// Discardable presentation hints. Process identity must still match a current census.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreLayout {
    pub monitor: Option<(u16, bool)>,
    pub monitor_index: Option<usize>,
    pub offset: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Neighbor {
    File(u32),
    Diff(u32),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotView {
    pub focused: Option<Neighbor>,
    pub boot: String,
    pub agent: String,
    pub position: usize,
    pub width: u16,
    pub diff: Option<u16>,
    pub file: Option<(u16, String, String)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreSlotMeta {
    #[serde(default)]
    pub draft_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<SlotView>,
    #[serde(default)]
    pub project_key: Option<String>,
    pub project_dir: PathBuf,
    #[serde(default)]
    pub rollout_id: Option<String>,
    #[serde(default)]
    pub session_scope: Option<String>,
    pub posture: String,
    #[serde(default)]
    pub grant_ids: Vec<String>,
    #[serde(default = "default_stage_tab")]
    pub stage_tab: String,
    #[serde(default)]
    pub was_running: bool,
    #[serde(default)]
    pub had_pending_requests: bool,
    #[serde(default)]
    pub shutdown_verified: bool,
}

fn default_stage_tab() -> String {
    "conversation".into()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoreSlot {
    pub id: String,
    pub meta: RestoreSlotMeta,
    pub draft_text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionSnapshot {
    pub saved_at_unix: u64,
    pub clean_shutdown: bool,
    pub focused_slot: Option<String>,
    pub slots: Vec<RestoreSlot>,
    pub layout: RestoreLayout,
}

impl SessionSnapshot {
    /// An explicit launch bypassed the previous cards. Preserve their drafts
    /// without applying any old navigation or opening a project.
    pub(crate) fn keep_unopened_drafts(&mut self, previous: Self) {
        for mut slot in previous.slots {
            if slot.draft_text.trim().is_empty() {
                continue;
            }
            slot.id = format!("slot-{}", self.slots.len());
            if let Some(view) = &mut slot.meta.view {
                view.focused = None;
            }
            self.slots.push(slot);
        }
    }

    pub fn now_unix() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }
}

/// Directory holding plain-file restore state (`gui-session/` beside `gui-prefs.json`).
pub fn snapshot_dir() -> Option<PathBuf> {
    crate::prefs::prefs_path().and_then(|p| p.parent().map(|dir| dir.join("gui-session")))
}

fn valid_slot_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    fs::create_dir_all(parent)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    let tmp = parent.join(format!(".{name}.{}.tmp", std::process::id()));
    use std::io::Write;
    let mut file = fs::File::create(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(&tmp, path)
}

/// Atomically write `gui-session/` (`state.json`, `slots/<id>/meta.json`, `slots/<id>/draft`).
pub fn save_snapshot_to_dir(dir: &Path, snapshot: &SessionSnapshot) -> std::io::Result<()> {
    if snapshot.slots.is_empty() && snapshot.layout.monitor.is_none() {
        clear_snapshot_dir(dir);
        return Ok(());
    }
    let slots_dir = dir.join("slots");
    fs::create_dir_all(&slots_dir)?;

    let mut slot_order = Vec::with_capacity(snapshot.slots.len());
    let mut keep = HashSet::with_capacity(snapshot.slots.len());
    for slot in &snapshot.slots {
        if !valid_slot_id(&slot.id) {
            continue;
        }
        let slot_dir = slots_dir.join(&slot.id);
        fs::create_dir_all(&slot_dir)?;
        let meta_bytes = serde_json::to_vec_pretty(&slot.meta)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
        write_atomic(&slot_dir.join("meta.json"), &meta_bytes)?;
        let draft_path = slot_dir.join("draft");
        if slot.draft_text.is_empty() {
            let _ = fs::remove_file(&draft_path);
        } else {
            write_atomic(&draft_path, slot.draft_text.as_bytes())?;
        }
        keep.insert(slot.id.clone());
        slot_order.push(slot.id.clone());
    }

    if let Ok(entries) = fs::read_dir(&slots_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !keep.contains(&name) {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }

    let focused_slot = snapshot
        .focused_slot
        .as_ref()
        .filter(|id| keep.contains(id.as_str()))
        .cloned()
        .or_else(|| slot_order.first().cloned());

    let state = SessionStateFile {
        version: SNAPSHOT_VERSION,
        saved_at_unix: snapshot.saved_at_unix,
        clean_shutdown: snapshot.clean_shutdown,
        focused_slot,
        slot_order,
        layout: snapshot.layout.clone(),
    };
    let state_bytes = serde_json::to_vec_pretty(&state)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    write_atomic(&dir.join("state.json"), &state_bytes)
}

/// Two-phase shutdown finalizer: mark verified slots among `participating_slots`
/// and update `clean_shutdown` after `shutdown_all`, leaving carried-over unresolved
/// slots with their prior `shutdown_verified` state intact.
pub fn finalize_shutdown_in_dir(
    dir: &Path,
    participating_slots: &HashSet<String>,
    failed_slots: &HashSet<String>,
    all_clean: bool,
) -> std::io::Result<()> {
    let Some(mut snapshot) = load_snapshot_from_dir(dir) else {
        return Ok(());
    };
    for slot in &mut snapshot.slots {
        if participating_slots.contains(&slot.id) {
            slot.meta.shutdown_verified = !failed_slots.contains(&slot.id);
        }
    }
    snapshot.clean_shutdown = all_clean
        && failed_slots.is_empty()
        && snapshot.slots.iter().all(|s| s.meta.shutdown_verified);
    save_snapshot_to_dir(dir, &snapshot)
}

/// Load `gui-session/` if present and valid (`version == 1`).
pub fn load_snapshot_from_dir(dir: &Path) -> Option<SessionSnapshot> {
    let state_bytes = fs::read(dir.join("state.json")).ok()?;
    let state: SessionStateFile = serde_json::from_slice(&state_bytes).ok()?;
    if state.version != SNAPSHOT_VERSION {
        return None;
    }
    let slots_dir = dir.join("slots");
    let mut slots = Vec::with_capacity(state.slot_order.len());
    for id in &state.slot_order {
        if !valid_slot_id(id) {
            continue;
        }
        let slot_dir = slots_dir.join(id);
        let Ok(meta_bytes) = fs::read(slot_dir.join("meta.json")) else {
            continue;
        };
        let Ok(meta) = serde_json::from_slice::<RestoreSlotMeta>(&meta_bytes) else {
            continue;
        };
        let draft_text = fs::read_to_string(slot_dir.join("draft")).unwrap_or_default();
        slots.push(RestoreSlot {
            id: id.clone(),
            meta,
            draft_text,
        });
    }
    if slots.is_empty() && state.layout.monitor.is_none() {
        return None;
    }
    let focused_slot = state
        .focused_slot
        .filter(|id| slots.iter().any(|s| &s.id == id))
        .or_else(|| slots.first().map(|s| s.id.clone()));
    Some(SessionSnapshot {
        saved_at_unix: state.saved_at_unix,
        layout: state.layout,
        clean_shutdown: state.clean_shutdown,
        focused_slot,
        slots,
    })
}

/// Remove `gui-session/` completely.
pub fn clear_snapshot_dir(dir: &Path) {
    let _ = fs::remove_dir_all(dir);
}

pub fn save_snapshot(snapshot: &SessionSnapshot) {
    if cfg!(test) {
        return;
    }
    if let Some(dir) = snapshot_dir() {
        let _ = save_snapshot_to_dir(&dir, snapshot);
    }
}

pub fn finalize_shutdown(
    participating_slots: &HashSet<String>,
    failed_slots: &HashSet<String>,
    all_clean: bool,
) {
    if cfg!(test) {
        return;
    }
    if let Some(dir) = snapshot_dir() {
        let _ = finalize_shutdown_in_dir(&dir, participating_slots, failed_slots, all_clean);
    }
}

pub fn load_snapshot() -> Option<SessionSnapshot> {
    if cfg!(test) {
        return None;
    }
    snapshot_dir().and_then(|dir| load_snapshot_from_dir(&dir))
}

pub fn clear_snapshot() {
    if cfg!(test) {
        return;
    }
    if let Some(dir) = snapshot_dir() {
        clear_snapshot_dir(&dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "alan-gui-session-{name}-{}-{}",
            std::process::id(),
            SessionSnapshot::now_unix()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn parses_history_catalog_durable_and_ephemeral() {
        let durable = br#"{"current_rollout_id":"rollout-abc-123","ephemeral":false,"entries":[]}"#;
        assert_eq!(
            parse_history_catalog(durable),
            Some(HistoryContinuity {
                session_scope: None,
                source_rollout_id: None,
                current_rollout_id: Some("rollout-abc-123".into()),
                ephemeral: false,
                grant_ids: Vec::new(),
            })
        );
        let ephemeral = br#"{"current_rollout_id":"  ","ephemeral":true,"entries":[]}"#;
        assert_eq!(
            parse_history_catalog(ephemeral),
            Some(HistoryContinuity {
                session_scope: None,
                source_rollout_id: None,
                current_rollout_id: None,
                ephemeral: true,
                grant_ids: Vec::new(),
            })
        );
        assert_eq!(parse_history_catalog(b"not-json"), None);
    }

    #[test]
    fn plain_file_snapshot_round_trip_and_two_phase_finalize() {
        let dir = temp_dir("roundtrip");
        let snap = SessionSnapshot {
            saved_at_unix: 1_797_472_200,
            clean_shutdown: false,
            focused_slot: Some("slot-1".into()),
            layout: RestoreLayout {
                monitor: Some((380, true)),
                monitor_index: Some(1),
                offset: 327,
            },
            slots: vec![
                RestoreSlot {
                    id: "slot-0".into(),
                    meta: RestoreSlotMeta {
                        draft_only: false,
                        view: None,
                        project_key: Some("proj-a".into()),
                        project_dir: PathBuf::from("/tmp/repo-a"),
                        session_scope: None,
                        rollout_id: Some("rollout-a".into()),
                        posture: "governed".into(),
                        grant_ids: vec!["grant-1".into()],
                        stage_tab: "conversation".into(),
                        was_running: true,
                        had_pending_requests: false,
                        shutdown_verified: false,
                    },
                    draft_text: "unfinished prompt\nwith newline & \"quotes\"".into(),
                },
                RestoreSlot {
                    id: "slot-1".into(),
                    meta: RestoreSlotMeta {
                        draft_only: false,
                        view: None,
                        project_key: None,
                        project_dir: PathBuf::from("/tmp/repo-b"),
                        session_scope: None,
                        rollout_id: Some("rollout-b".into()),
                        posture: "smart".into(),
                        grant_ids: vec![],
                        stage_tab: "tape".into(),
                        was_running: false,
                        had_pending_requests: true,
                        shutdown_verified: false,
                    },
                    draft_text: String::new(),
                },
            ],
        };

        save_snapshot_to_dir(&dir, &snap).expect("save snapshot");
        // Verify raw UTF-8 draft file exists for slot-0 and is omitted for slot-1.
        assert_eq!(
            fs::read_to_string(dir.join("slots/slot-0/draft")).expect("raw draft"),
            "unfinished prompt\nwith newline & \"quotes\""
        );
        assert!(!dir.join("slots/slot-1/draft").exists());

        let loaded = load_snapshot_from_dir(&dir).expect("load snapshot");
        assert_eq!(loaded, snap);

        // Two-phase finalize: slot-0 failed, slot-1 verified -> clean_shutdown stays false.
        let participating: HashSet<String> = ["slot-0".to_string(), "slot-1".to_string()]
            .into_iter()
            .collect();
        let failed: HashSet<String> = ["slot-0".to_string()].into_iter().collect();
        finalize_shutdown_in_dir(&dir, &participating, &failed, false).expect("finalize partial");
        let after_partial = load_snapshot_from_dir(&dir).expect("load partial");
        assert!(!after_partial.clean_shutdown);
        assert!(!after_partial.slots[0].meta.shutdown_verified);
        assert!(after_partial.slots[1].meta.shutdown_verified);

        // Finalizing only slot-1 must leave carried-over unverified slot-0 unverified.
        let only_slot_1: HashSet<String> = ["slot-1".to_string()].into_iter().collect();
        finalize_shutdown_in_dir(&dir, &only_slot_1, &HashSet::new(), true)
            .expect("finalize carried-over");
        let after_carry = load_snapshot_from_dir(&dir).expect("load carry");
        assert!(!after_carry.clean_shutdown);
        assert!(!after_carry.slots[0].meta.shutdown_verified);
        assert!(after_carry.slots[1].meta.shutdown_verified);

        // Clean finalize covering all participating slots marks everything verified.
        finalize_shutdown_in_dir(&dir, &participating, &HashSet::new(), true)
            .expect("finalize clean");
        let after_clean = load_snapshot_from_dir(&dir).expect("load clean");
        assert!(after_clean.clean_shutdown);
        assert!(after_clean.slots.iter().all(|s| s.meta.shutdown_verified));

        clear_snapshot_dir(&dir);
        assert!(load_snapshot_from_dir(&dir).is_none());
    }

    #[test]
    fn rejects_unsupported_version_and_corrupt_files() {
        let dir = temp_dir("corrupt");
        fs::create_dir_all(&dir).expect("mkdir");
        fs::write(
            dir.join("state.json"),
            r#"{"version":99,"saved_at_unix":1,"clean_shutdown":true,"focused_slot":null,"slot_order":["s0"]}"#,
        )
        .expect("write v99");
        assert!(load_snapshot_from_dir(&dir).is_none());

        fs::write(dir.join("state.json"), b"{bad json").expect("write corrupt");
        assert!(load_snapshot_from_dir(&dir).is_none());
        let _ = fs::remove_dir_all(&dir);
    }
}

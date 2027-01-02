//! A patch is a readable projection. Its companion manifest and verified result
//! files survive clone deletion even when a hunk cannot represent the edit.
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use super::hash::sha256_file;
use super::manifest::{ManifestEntry, TreeManifest};
use super::{
    BASE_MANIFEST_FILE, CowWorkspaceError, CowWorkspaceManager, EvidenceSummaryDoc,
    FlushedWorkspaceEvidence, IntentProvenance, WorkspaceRecord, WorkspaceRef, generate_patch,
    now_ms, write_bytes_atomic, write_json_atomic,
};

pub(super) const PENDING: &str = "delivery-pending.json";

#[derive(Serialize, Deserialize)]
pub(super) struct Change {
    pub base: Option<ManifestEntry>,
    pub result: Option<ManifestEntry>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Delivery {
    pub version: u8,
    pub workspace_ref: WorkspaceRef,
    pub changes: BTreeMap<String, Change>,
}

impl CowWorkspaceManager {
    /// Move the existing base record before scanning, including on an empty
    /// handoff. A failed export leaves the record in place for offline recovery.
    pub(super) fn deliver(
        &self,
        id: &WorkspaceRef,
        provenance: &IntentProvenance,
        scorecard: Option<&str>,
        exiting: bool,
    ) -> Result<Option<FlushedWorkspaceEvidence>, CowWorkspaceError> {
        let (record, store) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let store = state.config.system_store.clone();
            let record = state
                .workspaces
                .get_mut(id)
                .ok_or_else(|| CowWorkspaceError::UnknownWorkspace(id.to_string()))?;
            if record.delivering || record.syncing || record.exporting || record.reclaiming {
                return Err(CowWorkspaceError::InvalidInput(
                    "delivery already active or workspace reclaiming".into(),
                ));
            }
            let pending = record.workspace_dir.join(PENDING);
            if !pending.try_exists()? {
                fs::rename(record.workspace_dir.join(BASE_MANIFEST_FILE), pending)?;
            }
            record.delivering = true;
            (record.clone(), store)
        };
        let outcome = store
            .cow_workspace_evidence()
            .and_then(|dir| record.capture(&dir, provenance, scorecard, exiting));
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(record) = state.workspaces.get_mut(id) {
            record.delivering = false;
            if outcome.is_err() {
                record.delivery = Some(super::DeliveryStatus::RecoveryRequired);
            }
            if let Ok(captured) = &outcome {
                if let Some((evidence, manifest)) = captured {
                    record.verified_flushed_manifest =
                        Some((evidence.patch_file_name.clone(), manifest.clone()));
                    if !exiting {
                        record.handoff = Some(evidence.clone());
                        record.delivery = Some(super::DeliveryStatus::Prepared);
                    }
                } else if !exiting {
                    record.handoff = None;
                    record.delivery = None;
                }
                fs::rename(
                    record.workspace_dir.join(PENDING),
                    record.workspace_dir.join(BASE_MANIFEST_FILE),
                )?;
            }
        }
        outcome
            .map(|captured| captured.map(|(evidence, _)| evidence))
            .map_err(Into::into)
    }
}

impl WorkspaceRecord {
    fn capture(
        &self,
        dir: &Path,
        provenance: &IntentProvenance,
        scorecard: Option<&str>,
        exiting: bool,
    ) -> Result<Option<(FlushedWorkspaceEvidence, TreeManifest)>> {
        let current = TreeManifest::scan(&self.tree_path, &self.excludes)?;
        let id = &self.workspace_ref;
        let mut report = generate_patch(self, &current, provenance)?;
        if report.diff_summary.is_empty() && scorecard.is_none() {
            return Ok(None);
        }
        fs::create_dir_all(dir)?;
        let stage = tempfile::tempdir_in(dir)?;
        let mut changes = BTreeMap::new();
        for change in &report.diff_summary.changed_paths {
            let path = &change.path;
            let mut base = self.base_manifest.entries.get(path).cloned();
            if let Some(ManifestEntry::File { base_blob, .. }) = &mut base {
                *base_blob = None; // offsets into a retired pack have no meaning
            }
            let result = current.entries.get(path).cloned();
            if let Some(ManifestEntry::File { sha256, size, .. }) = &result {
                let blob = stage.path().join(sha256);
                if !blob.try_exists()? {
                    let mut input = fs::File::open(self.tree_path.join(path))?;
                    let mut output = fs::File::create_new(&blob)?;
                    std::io::copy(&mut input, &mut output)?;
                    output.sync_all()?;
                    let (hash, len) = sha256_file(&blob)?;
                    ensure!(
                        len == *size && hash == *sha256,
                        "workspace changed during capture"
                    );
                }
            }
            changes.insert(path.clone(), Change { base, result });
        }
        let delivery = Delivery {
            version: 1,
            workspace_ref: id.clone(),
            changes,
        };
        write_json_atomic(
            &stage.path().join("manifest.json"),
            &delivery,
            "delivery manifest",
        )?;
        let verified = TreeManifest::scan(&self.tree_path, &self.excludes)?;
        ensure!(
            current.entries == verified.entries,
            "workspace changed during delivery"
        );
        let generation = format!("{id}-{}", uuid::Uuid::new_v4());
        let stem = if exiting { id.as_str() } else { &generation };
        let patch_file_name = format!("{stem}.patch");
        let summary_file_name = format!("{stem}.summary.json");
        report
            .patch_text
            .insert_str(0, &format!("Alan-Delivery: {generation}/manifest.json\n"));
        fs::rename(stage.path(), dir.join(&generation))?;
        write_bytes_atomic(
            &dir.join(&patch_file_name),
            report.patch_text.as_bytes(),
            "evidence patch",
        )?;
        write_json_atomic(
            &dir.join(&summary_file_name),
            &EvidenceSummaryDoc {
                workspace_ref: id.clone(),
                backing_kind: self.backing_kind,
                patch_file_name: patch_file_name.clone(),
                diff_summary: report.diff_summary.clone(),
                provenance: provenance.clone(),
                scorecard_summary: scorecard.map(ToString::to_string),
                flushed_at_ms: now_ms(),
            },
            "evidence summary",
        )?;
        Ok(Some((
            FlushedWorkspaceEvidence {
                workspace_ref: id.clone(),
                backing_kind: self.backing_kind,
                patch_file_name,
                summary_file_name,
                diff_summary: report.diff_summary,
                provenance: provenance.clone(),
            },
            verified,
        )))
    }
}

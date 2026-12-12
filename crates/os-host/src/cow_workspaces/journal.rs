//! Intent and observation only. A Host restart never replays workspace writes.
use super::evidence::Delivery;
use super::hash::{Sha256, to_hex};

use super::{CowWorkspaceManager, WorkspaceRef, sync, write_json_atomic};
use crate::paths::SystemStorePaths;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize)]
pub(super) struct Intent {
    version: u8,
    target: String,
    generation: String,
    pub audit_record_id: String,
    pub applied: bool,
}

/// A read-only comparison with the last explicit sync attempt. Paths are relative.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SyncInspection {
    pub applied: bool,
    pub original: Vec<String>,
    pub intended: Vec<String>,
    pub unexpected: Vec<String>,
}

fn identity(root: &Path) -> Result<String> {
    use std::os::unix::fs::MetadataExt;
    let metadata = root.symlink_metadata()?;
    ensure!(metadata.is_dir(), "expected a Host directory");
    let mut bytes = root.canonicalize()?.as_os_str().as_encoded_bytes().to_vec();
    bytes.extend(metadata.dev().to_le_bytes());
    bytes.extend(metadata.ino().to_le_bytes());
    Ok(to_hex(&Sha256::digest_bytes(&bytes)))
}

pub(super) fn path(store: &SystemStorePaths, id: &WorkspaceRef) -> Result<PathBuf> {
    WorkspaceRef::parse(id.as_str())?;
    Ok(store
        .service("host-mount")?
        .join(format!("cow-sync-{id}.json")))
}

pub(super) fn read(path: &Path) -> Result<Option<Intent>> {
    if !path.try_exists()? {
        return Ok(None);
    }
    let intent: Intent = serde_json::from_slice(&fs::read(path)?)?;
    ensure!(intent.version == 1, "unsupported sync intent");
    Ok(Some(intent))
}

impl Intent {
    pub fn new(host: &Path, patch: &str) -> Result<Self> {
        let generation = patch
            .strip_suffix(".patch")
            .ok_or_else(|| anyhow::anyhow!("invalid delivery reference"))?;
        Ok(Self {
            version: 1,
            target: identity(host)?,
            generation: generation.to_owned(),
            audit_record_id: format!("sync-{}", uuid::Uuid::new_v4()),
            applied: false,
        })
    }

    pub fn delivery(
        &self,
        store: &SystemStorePaths,
        id: &WorkspaceRef,
    ) -> Result<(Delivery, PathBuf)> {
        WorkspaceRef::parse(&self.generation)?;
        let dir = store.cow_workspace_evidence()?.join(&self.generation);
        let delivery: Delivery = serde_json::from_slice(&fs::read(dir.join("manifest.json"))?)?;
        ensure!(
            delivery.version == 1 && delivery.workspace_ref == *id,
            "wrong delivery manifest"
        );
        Ok((delivery, dir))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        write_json_atomic(path, self, "sync intent")?;
        if let Some(dir) = path.parent() {
            fs::File::open(dir)?.sync_all()?;
        }
        Ok(())
    }
}

impl CowWorkspaceManager {
    /// Compare a previously authorized Host directory with its recorded sync.
    /// The caller supplies the target again. The record grants no access.
    pub fn inspect_sync(&self, id: &WorkspaceRef, host: &Path) -> Result<Option<SyncInspection>> {
        let store = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .config
            .system_store
            .clone();
        let Some(intent) = read(&path(&store, id)?)? else {
            return Ok(None);
        };
        ensure!(identity(host)? == intent.target, "different sync target");
        let (delivery, _) = intent.delivery(&store, id)?;
        let mut report = SyncInspection {
            applied: intent.applied,
            ..Default::default()
        };
        for (rel, change) in delivery.changes {
            match sync::observe(host, &rel) {
                Ok(now) if now == change.result => report.intended.push(rel),
                Ok(now) if now == change.base => report.original.push(rel),
                _ => report.unexpected.push(rel),
            }
        }
        Ok(Some(report))
    }
}

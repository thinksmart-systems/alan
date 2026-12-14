//! Evidence for the recorder selected by a completed child. The Ledger is
//! Host-private. A pointer by itself cannot authorize loading other history.
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::WorkstreamRecord;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CheckpointEvidence {
    Unavailable,
    Sha256(String),
}

impl WorkstreamRecord {
    pub(in crate::runtime) async fn record_checkpoint(
        &mut self,
        project: &str,
        directory: Option<&Path>,
        checkpoint: Option<&str>,
    ) {
        self.checkpoint_evidence = Some(
            revision(project, &self.name, directory, checkpoint)
                .await
                .map(CheckpointEvidence::Sha256)
                .unwrap_or(CheckpointEvidence::Unavailable),
        );
    }

    pub(in crate::runtime) fn checkpoint_sha256(&self) -> Option<&str> {
        match self.checkpoint_evidence.as_ref()? {
            CheckpointEvidence::Sha256(hash) => Some(hash),
            CheckpointEvidence::Unavailable => None,
        }
    }

    /// Check a selected checkpoint under the current stream lease before
    /// allocating an isolated workspace or transitioning the record.
    pub async fn verify_checkpoint(&self, project: &str, directory: Option<&Path>) -> Result<()> {
        let Some(CheckpointEvidence::Sha256(expected)) = &self.checkpoint_evidence else {
            anyhow::bail!("no verified checkpoint for this workstream");
        };
        let observed = revision(
            project,
            &self.name,
            directory,
            self.last_checkpoint_ref.as_deref(),
        )
        .await
        .context("checkpoint unavailable")?;
        ensure!(*expected == observed, "workstream checkpoint changed");
        Ok(())
    }

    pub(in crate::runtime) fn has_checkpoint_history(&self) -> bool {
        self.checkpoint_evidence.is_some()
            || self.last_checkpoint_ref.is_some()
            || self.rollout_ref.is_some()
    }
}

async fn revision(
    project: &str,
    name: &str,
    directory: Option<&Path>,
    checkpoint: Option<&str>,
) -> Option<String> {
    read_revision(project, name, directory, checkpoint, false)
        .await
        .map(|(hash, _)| hash)
}

/// Read fork context from the same descriptor and bytes we hash. Ordinary
/// verification streams the digest without buffering the recorder.
pub(super) async fn read_revision(
    project: &str,
    name: &str,
    directory: Option<&Path>,
    checkpoint: Option<&str>,
    capture: bool,
) -> Option<(String, Vec<u8>)> {
    let path = Path::new(checkpoint?);
    if path.parent()? != directory? || path.extension()? != "jsonl" {
        return None;
    }
    let mut hash = Sha256::new();
    for field in [
        "alan-workstream-checkpoint-v1",
        project,
        name,
        path.file_name()?.to_str()?,
    ] {
        hash.update((field.len() as u64).to_be_bytes());
        hash.update(field);
    }
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || {
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let mut file = options.open(path).ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() == 0 {
            return None;
        }
        use std::io::Read;
        if capture && meta.len() > 32 * 1024 * 1024 {
            return None;
        }
        let mut selected = Vec::new();
        let mut bytes = [0; 16384];
        let mut remaining = meta.len();
        while remaining != 0 {
            let count = remaining.min(bytes.len() as u64) as usize;
            file.read_exact(&mut bytes[..count]).ok()?;
            hash.update(&bytes[..count]);
            if capture {
                selected.extend_from_slice(&bytes[..count]);
            }
            remaining -= count as u64;
        }
        let after = file.metadata().ok()?;
        (after.len() == meta.len() && after.modified().ok()? == meta.modified().ok()?)
            .then(|| (hex::encode(hash.finalize()), selected))
    })
    .await
    .ok()?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::project_workstreams::WorkstreamPersistence;
    use std::fs;

    #[tokio::test]
    async fn checkpoint_is_scoped_to_project_stream_name_file_and_bytes() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        let path = base.join("original.jsonl");
        fs::write(&path, "original").unwrap();
        let mut record = WorkstreamRecord::new("auth", "Test", WorkstreamPersistence::Persistent);
        record.last_checkpoint_ref = Some(path.display().to_string());
        let mut old = serde_json::to_value(&record).unwrap();
        old.as_object_mut().unwrap().remove("checkpoint_evidence");
        let legacy: WorkstreamRecord = serde_json::from_value(old).unwrap();
        assert!(legacy.verify_checkpoint("a", Some(base)).await.is_err());
        record
            .record_checkpoint("a", Some(base), path.to_str())
            .await;
        record.verify_checkpoint("a", Some(base)).await.unwrap();
        assert!(record.verify_checkpoint("b", Some(base)).await.is_err());
        assert!(record.verify_checkpoint("a", None).await.is_err());
        let mut copy = record.clone();
        copy.name = "other".into();
        assert!(copy.verify_checkpoint("a", Some(base)).await.is_err());
        let other = base.join("other.jsonl");
        fs::copy(&path, &other).unwrap();
        copy = record.clone();
        copy.last_checkpoint_ref = Some(other.display().to_string());
        assert!(copy.verify_checkpoint("a", Some(base)).await.is_err());
        fs::remove_file(&path).unwrap();
        assert!(record.verify_checkpoint("a", Some(base)).await.is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&other, &path).unwrap();
            assert!(record.verify_checkpoint("a", Some(base)).await.is_err());
        }
    }
}

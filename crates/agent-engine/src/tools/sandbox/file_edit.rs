//! Native fallback for a Tool without a Process namespace. Cooperating file
//! writers lease the original inode. Outside edits are checked before rename.
use std::io::{Read as _, Seek as _, Write as _};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::Path;

use anyhow::{Context, Result, ensure};

use super::Sandbox;

impl Sandbox {
    /// Apply a bounded edit under the same authority as ordinary reads and writes.
    pub async fn edit_file<T>(
        &self,
        path: &Path,
        limit: usize,
        edit: impl FnOnce(&[u8]) -> Result<(String, T)>,
    ) -> Result<T> {
        self.authorize_file_read(path)?;
        self.authorize_file_write(path)?;
        let target = path.to_owned();
        let (mut file, before, original) = tokio::task::spawn_blocking(move || {
            let mut file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(target)
                .context("Failed to open file for edit")?;
            file.try_lock()
                .context("Edit conflict acquiring writer lease")?;
            let before = file.metadata()?;
            ensure!(
                before.is_file() && before.nlink() == 1,
                "Not a regular single-link file"
            );
            let original = read_bounded(&mut file, limit)?;
            Ok::<_, anyhow::Error>((file, before, original))
        })
        .await??;
        let (replacement, result) = edit(&original)?;
        ensure!(
            replacement.len() <= limit,
            "Edit exceeds {limit} byte limit"
        );

        let parent = path.parent().context("Missing edit parent")?.to_owned();
        // Only staging runs on the worker. If the Tool is cancelled while
        // waiting, dropping its result removes the pending file and lease.
        let (_lease, expected, staged) = tokio::task::spawn_blocking(move || {
            let mut staged = tempfile::NamedTempFile::new_in(parent)?;
            staged.write_all(replacement.as_bytes())?;
            staged.as_file().set_permissions(before.permissions())?;
            staged.as_file().sync_all()?;
            file.rewind()?;
            ensure!(
                read_bounded(&mut file, limit)? == original,
                "Edit conflict: content changed"
            );
            Ok::<_, anyhow::Error>((file, identity(&before), staged))
        })
        .await??;
        self.authorize_file_write(path)?;
        ensure!(
            expected == identity(&path.symlink_metadata()?),
            "Edit conflict: target changed"
        );
        staged.persist(path).map_err(|error| error.error)?;
        Ok(result)
    }
}

fn read_bounded(file: &mut std::fs::File, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take((limit as u64).saturating_add(1))
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= limit, "File exceeds {limit} byte read limit");
    Ok(bytes)
}

fn identity(metadata: &std::fs::Metadata) -> (u64, u64, i64, i64) {
    (
        metadata.dev(),
        metadata.ino(),
        metadata.ctime(),
        metadata.ctime_nsec(),
    )
}

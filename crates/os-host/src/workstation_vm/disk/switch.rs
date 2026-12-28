//! Offline switches run under the Workstation lock. Directory identities decide
//! activation. The journal survives until platform reconciliation and retirement.
use super::super::{STATE_FILE, read_persisted_state, substrate, write_persisted_state};
use super::*;
use std::os::unix::fs::MetadataExt;

const JOURNAL: &str = "disk-switch-v1.json";
const REPAIR: &str =
    "Workstation disk incomplete or ambiguous. Preserve disk, staging and snapshots for repair";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Switch {
    id: Uuid,
    old: u64,
    new: u64,
    snapshot: Option<String>,
    purge: bool,
    reconciled: bool,
}

fn identity(path: &Path) -> Result<Option<u64>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(meta.is_dir(), REPAIR);
            Ok(Some(meta.ino()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn complete(path: &Path) -> Result<()> {
    for dir in [
        path.to_owned(),
        path.join(DISK_IMAGE_DIR),
        path.join(DISK_DATA_DIR),
        path.join(DISK_DATA_DIR).join(PERSONAL_SUBDIR),
        path.join(DISK_DATA_DIR).join(ROOTFS_SUBDIR),
        path.join(DISK_DATA_DIR).join(CACHE_SUBDIR),
        path.join(DISK_DATA_DIR).join(BROWSER_PROFILE_SUBDIR),
    ] {
        ensure!(identity(&dir)?.is_some(), REPAIR);
    }
    let image =
        fs::symlink_metadata(path.join(DISK_IMAGE_DIR).join(DISK_IMAGE_FILE)).context(REPAIR)?;
    ensure!(image.is_file(), REPAIR);
    validate_disk_size(image.len())
}

fn sync(path: &Path) -> Result<()> {
    File::open(path)?.sync_all()?;
    Ok(())
}

fn flush_tree(path: &Path) -> Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            flush_tree(&entry.path())?;
        } else if kind.is_file() {
            sync(&entry.path())?;
        }
    }
    sync(path)
}

impl WorkstationDiskLayout {
    fn sync_parents(&self) -> Result<()> {
        sync(&self.staging_dir)?;
        sync(&self.root)
    }

    fn pending(&self) -> Result<Option<Switch>> {
        let path = self.root.join(JOURNAL);
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
            Ok(meta) => {
                ensure!(meta.is_file() && meta.len() <= 4096, REPAIR);
                let tx: Switch = serde_json::from_slice(&fs::read(path)?).context(REPAIR)?;
                ensure!(
                    tx.old != tx.new && !(tx.snapshot.is_some() && tx.purge),
                    REPAIR
                );
                Ok(Some(tx))
            }
        }
    }

    fn check_disk(&self) -> Result<()> {
        identity(&self.snapshots_dir)?;
        let active = identity(&self.disk_dir)?.is_some();
        if active {
            complete(&self.disk_dir)?;
        }
        if identity(&self.staging_dir)?.is_some() {
            for entry in fs::read_dir(&self.staging_dir)? {
                let name = entry?.file_name();
                let name = name.as_encoded_bytes();
                ensure!(
                    active && !name.starts_with(b"old-") && !name.starts_with(b"purge-"),
                    REPAIR
                );
            }
        }
        if !active {
            ensure!(
                !self.root.join(STATE_FILE).try_exists()?
                    && (identity(&self.snapshots_dir)?.is_none()
                        || fs::read_dir(&self.snapshots_dir)?.next().is_none()),
                REPAIR
            );
        }
        Ok(())
    }

    pub(in crate::workstation_vm) fn disk_inspectable(&self) -> bool {
        identity(&self.snapshots_dir).is_ok()
            && identity(&self.disk_dir).is_ok_and(|id| id.is_some())
            && complete(&self.disk_dir).is_ok()
    }

    pub(in crate::workstation_vm) fn disk_notice(&self) -> Option<String> {
        let inspect = || -> Result<Option<&str>> {
            let Some(tx) = self.pending()? else {
                self.check_disk()?;
                return Ok(None);
            };
            let applied = tx.applied(self)?;
            Ok(Some(match (applied, tx.reconciled) {
                (true, true) => "Disk switch applied. Cleanup pending.",
                (true, false) => {
                    "Disk switch applied. Restart to reconcile Workstation state before use."
                }
                _ => "Disk switch interrupted. Restart to recover the prior disk.",
            }))
        };
        inspect().unwrap_or(Some(REPAIR)).map(str::to_owned)
    }

    pub(in crate::workstation_vm) fn recover(&self) -> Result<()> {
        if let Some(tx) = self.pending()? {
            tx.finish(self)?;
            ensure!(
                self.pending()?.is_none(),
                "disk switch applied, cleanup pending. Retry cleanup before modifying snapshots or disk"
            );
        }
        self.check_disk()
    }

    pub(super) fn recover_for_boot(&self) -> Result<()> {
        if let Some(tx) = self.pending()? {
            tx.finish(self)?;
            if let Some(tx) = self.pending()? {
                ensure!(tx.reconciled && tx.applied(self)?, REPAIR);
                return Ok(());
            }
        }
        self.check_disk()
    }

    pub(super) fn activate(&self, id: Uuid, snapshot: Option<String>, purge: bool) -> Result<()> {
        let staged = self.staging_dir.join(format!("next-{id}"));
        let prepare = || -> Result<Switch> {
            complete(&staged)?;
            interrupt("flush")?;
            flush_tree(&staged)?;
            sync(&self.staging_dir)?;
            let tx = Switch {
                id,
                old: identity(&self.disk_dir)?.context(REPAIR)?,
                new: identity(&staged)?.context(REPAIR)?,
                snapshot,
                purge,
                reconciled: false,
            };
            tx.save(self)?;
            Ok(tx)
        };
        let tx = prepare().inspect_err(|_| {
            if matches!(self.pending(), Ok(None)) {
                let _ = remove_dir_all_writable(&staged);
            }
        })?;
        interrupt("prepared")?;
        fs::rename(&self.disk_dir, tx.backup(self))?;
        self.sync_parents()?;
        interrupt("moved")?;
        fs::rename(&staged, &self.disk_dir)?;
        self.sync_parents()
            .context("disk switch applied, directory sync pending")?;
        interrupt("activated")?;
        tx.finish(self)
    }
}

impl Switch {
    fn save(&self, d: &WorkstationDiskLayout) -> Result<()> {
        write_json_atomic(&d.root.join(JOURNAL), self, "Workstation disk switch")?;
        sync(&d.root)
    }
    fn backup(&self, d: &WorkstationDiskLayout) -> PathBuf {
        d.staging_dir.join(format!("old-{}", self.id))
    }
    fn staged(&self, d: &WorkstationDiskLayout) -> PathBuf {
        d.staging_dir.join(format!("next-{}", self.id))
    }
    fn applied(&self, d: &WorkstationDiskLayout) -> Result<bool> {
        ensure!(identity(&d.staging_dir)?.is_some(), REPAIR);
        identity(&d.snapshots_dir)?;
        for entry in fs::read_dir(&d.staging_dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let bytes = name.as_encoded_bytes();
            if bytes.starts_with(b"old-") || bytes.starts_with(b"purge-") {
                ensure!(
                    entry.path() == self.backup(d)
                        || (self.purge && entry.path() == self.retired_snapshots(d)),
                    REPAIR
                );
            }
        }
        let a = identity(&d.disk_dir)?;
        let b = identity(&self.backup(d))?;
        let n = identity(&self.staged(d))?;
        if a == Some(self.new)
            && n.is_none()
            && (b == Some(self.old) || (self.reconciled && b.is_none()))
        {
            complete(&d.disk_dir)?;
            return Ok(true);
        }
        ensure!(
            !self.reconciled && (n == Some(self.new) || n.is_none()),
            REPAIR
        );
        if a == Some(self.old) && b.is_none() {
            complete(&d.disk_dir)?;
        } else {
            ensure!(
                a.is_none() && b == Some(self.old) && n == Some(self.new),
                REPAIR
            );
            complete(&self.backup(d))?;
        }
        Ok(false)
    }

    fn finish(mut self, d: &WorkstationDiskLayout) -> Result<()> {
        if self.applied(d)? {
            if !self.reconciled {
                self.reconcile(d)
                    .context("disk switch applied, Workstation reconciliation pending")?;
                self.reconciled = true;
                self.save(d)
                    .context("disk switch applied, reconciliation checkpoint pending")?;
            }
            let cleanup = || -> Result<()> {
                interrupt("cleanup")?;
                remove_dir_all_writable(&self.backup(d))?;
                if self.purge {
                    remove_dir_all_writable(&self.retired_snapshots(d))?;
                }
                Ok(())
            };
            if let Err(error) = cleanup() {
                tracing::warn!(%error, "Workstation disk switch applied, cleanup pending");
                return Ok(());
            }
        } else {
            if identity(&d.disk_dir)?.is_none() {
                fs::rename(self.backup(d), &d.disk_dir)?;
                d.sync_parents()?;
                interrupt("restored")?;
            }
            remove_dir_all_writable(&self.staged(d))?;
        }
        d.sync_parents()?;
        fs::remove_file(d.root.join(JOURNAL))?;
        sync(&d.root)
    }

    fn retired_snapshots(&self, d: &WorkstationDiskLayout) -> PathBuf {
        d.staging_dir.join(format!("purge-{}", self.id))
    }

    fn reconcile(&self, d: &WorkstationDiskLayout) -> Result<()> {
        substrate::invalidate_apple_container_generation(&d.root)?;
        if self.purge {
            let retired = self.retired_snapshots(d);
            if identity(&retired)?.is_none() && identity(&d.snapshots_dir)?.is_some() {
                fs::rename(&d.snapshots_dir, &retired)?;
                d.sync_parents()?;
                interrupt("purged")?;
            }
            ensure_private_dir(&d.snapshots_dir)?;
        }
        if let Some(mut state) = read_persisted_state(&d.root)? {
            state.disk_size_bytes = fs::metadata(&d.image_path)?.len();
            state.last_snapshot = self.snapshot.clone();
            state.updated_at_ms = now_ms();
            state.boot_id = None;
            state.host_pid = None;
            state.endpoint_dir = None;
            write_persisted_state(&d.root, &state)?;
        }
        sync(&d.root)
    }
}

#[cfg(not(test))]
fn interrupt(_step: &str) -> Result<()> {
    Ok(())
}

#[cfg(test)]
fn interrupt(step: &str) -> Result<()> {
    ensure!(
        std::env::var("ALAN_TEST_DISK_FAIL").as_deref() != Ok(step),
        "injected I/O failure"
    );
    if std::env::var("ALAN_TEST_DISK_EXIT").as_deref() == Ok(step) {
        std::process::exit(86);
    }
    Ok(())
}

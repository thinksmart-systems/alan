//! Dynamic read-only multi-domain Memory projection for Local Entry (`/mnt/mem`).
//!
//! Reconciles existing Memory Store domains beneath `stores_root` into a
//! [`LiveNamespace`] wrapped by [`MountFs`] so domains created, replaced, or
//! removed after Host startup (`default`, `personal`, `continuity`,
//! `project:<key>`, `app:<id>`) are observed immediately without restarting
//! the Host, while every mutation fails closed (`ErrorCode::NoAccess`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use alan_agent_engine::{MemoryDomain, list_existing_memory_domains, resolve_domain_store_dir};
use alan_ap::{
    ErrorCode, Fid, FileKind, FileServer, InProcessTransport, Offset, OpenMode, Qid, Stat,
};
use alan_hostfs::{HostDirAccess, HostDirFs};
use alan_kernel::{Access, LiveNamespace, MountFs, Namespace};
use anyhow::Result;
use async_trait::async_trait;

#[path = "local_memory/recall.rs"]
mod recall;

#[derive(Clone, Debug, PartialEq, Eq)]
struct MountedDomain {
    domain: MemoryDomain,
    dir: PathBuf,
    dev: u64,
    ino: u64,
}

impl MountedDomain {
    fn resolve(stores_root: &Path, domain: MemoryDomain) -> Result<Self> {
        let dir = resolve_domain_store_dir(stores_root, &domain)?;
        let meta = std::fs::symlink_metadata(&dir)?;
        anyhow::ensure!(meta.is_dir(), "expected a Memory Store directory");
        let (dev, ino) = dir_identity(&meta);
        Ok(Self {
            domain,
            dir,
            dev,
            ino,
        })
    }

    fn transport(&self, stores_root: &Path, access: Access) -> Result<InProcessTransport> {
        let backing = HostDirFs::new(
            &self.dir,
            match access {
                Access::ReadOnly => HostDirAccess::ReadOnly,
                Access::ReadWrite => HostDirAccess::ReadWrite,
            },
        )?;
        let mut ns = Namespace::new();
        ns.mount("/", InProcessTransport::new(Arc::new(backing)), access);
        ns.mount(
            "/recall",
            recall::Scope::One(self.clone()).transport(stores_root),
            Access::ReadOnly,
        );
        // Also prevent create("recall") on the writable document root.
        let fs = MountFs::new(ns).with_read_only_prefixes(["/recall"]);
        Ok(InProcessTransport::new(Arc::new(fs)))
    }
}

pub(super) fn open_store(stores_root: &Path, domain: &MemoryDomain) -> Result<InProcessTransport> {
    MountedDomain::resolve(stores_root, domain.clone())?.transport(stores_root, Access::ReadWrite)
}

struct ReconcileState {
    stores_root: PathBuf,
    live_ns: LiveNamespace,
    mounted: Mutex<BTreeMap<String, MountedDomain>>,
}

impl ReconcileState {
    fn reconcile(&self) -> Result<()> {
        let mut mounted = self
            .mounted
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let domains = match list_existing_memory_domains(&self.stores_root) {
            Ok(domains) => domains,
            Err(err) => {
                // Fail closed if the stores root (or a domain parent) becomes invalid/symlinked.
                for label in mounted.keys() {
                    self.live_ns.unmount(&format!("/{label}"));
                }
                mounted.clear();
                return Err(err);
            }
        };

        let mut desired = BTreeMap::new();
        for domain in domains {
            let label = domain.label();
            match MountedDomain::resolve(&self.stores_root, domain) {
                Ok(target) => {
                    desired.insert(label, target);
                }
                Err(err) => tracing::warn!(
                    domain = %label,
                    error = %err,
                    "skipping invalid memory domain in local /mnt/mem projection"
                ),
            }
        }

        let stale: Vec<String> = mounted
            .keys()
            .filter(|label| !desired.contains_key(*label))
            .cloned()
            .collect();
        for label in stale {
            self.live_ns.unmount(&format!("/{label}"));
            mounted.remove(&label);
        }

        for (label, target) in desired {
            if mounted.get(&label) == Some(&target) {
                continue;
            }
            match target.transport(&self.stores_root, Access::ReadOnly) {
                Ok(transport) => {
                    self.live_ns
                        .replace_mount(&format!("/{label}"), transport, Access::ReadOnly);
                    mounted.insert(label, target);
                }
                Err(err) => {
                    tracing::warn!(
                        domain = %label,
                        error = %err,
                        "failed to open read-only memory domain backing; unmounting if present"
                    );
                    if mounted.remove(&label).is_some() {
                        self.live_ns.unmount(&format!("/{label}"));
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(unix)]
fn dir_identity(meta: &std::fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

#[cfg(not(unix))]
fn dir_identity(_meta: &std::fs::Metadata) -> (u64, u64) {
    (0, 0)
}

struct LocalMemoryMultiDomainFs {
    state: Arc<ReconcileState>,
    inner: MountFs,
}

impl LocalMemoryMultiDomainFs {
    fn new(stores_root: PathBuf) -> Result<Self> {
        let live_ns = LiveNamespace::new(Namespace::new());
        let inner = MountFs::from_live_namespace(live_ns.clone());
        let state = Arc::new(ReconcileState {
            stores_root,
            live_ns,
            mounted: Mutex::new(BTreeMap::new()),
        });
        state.live_ns.mount(
            "/recall",
            recall::Scope::Visible(Arc::downgrade(&state)).transport(&state.stores_root),
            Access::ReadOnly,
        );
        state.reconcile()?;
        Ok(Self { state, inner })
    }

    async fn reconcile_async(&self) -> Result<(), ErrorCode> {
        let state = Arc::clone(&self.state);
        match tokio::task::spawn_blocking(move || state.reconcile()).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(err)) => {
                tracing::warn!(
                    error = %err,
                    "failed to reconcile local multi-domain memory projection"
                );
                Err(ErrorCode::Io)
            }
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "local multi-domain memory reconcile task aborted"
                );
                Err(ErrorCode::Io)
            }
        }
    }
}

#[async_trait]
impl FileServer for LocalMemoryMultiDomainFs {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        self.reconcile_async().await?;
        self.inner.walk(fid, newfid, names).await
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        if mode.is_write() {
            return Err(ErrorCode::NoAccess);
        }
        self.reconcile_async().await?;
        self.inner.open(fid, mode).await
    }

    async fn read(&self, fid: Fid, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        if offset == 0 {
            self.reconcile_async().await?;
        }
        self.inner.read(fid, offset, count).await
    }

    async fn write(&self, _fid: Fid, _offset: Offset, _data: &[u8]) -> Result<u32, ErrorCode> {
        Err(ErrorCode::NoAccess)
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        self.reconcile_async().await?;
        self.inner.stat(fid).await
    }

    async fn create(
        &self,
        _fid: Fid,
        _newfid: Fid,
        _name: &str,
        _kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        Err(ErrorCode::NoAccess)
    }

    async fn remove(&self, _fid: Fid) -> Result<(), ErrorCode> {
        Err(ErrorCode::NoAccess)
    }

    async fn discard(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.inner.discard(fid).await
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.inner.clunk(fid).await
    }
}

/// Build a dynamically reconciled read-only multi-domain Memory [`FileServer`] for Local Entry.
pub(crate) fn build_multi_domain_memory_fs(stores_root: &Path) -> Result<Arc<dyn FileServer>> {
    Ok(Arc::new(LocalMemoryMultiDomainFs::new(
        stores_root.to_path_buf(),
    )?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alan_shell::Shell;

    #[tokio::test]
    async fn discovers_post_startup_domains_rebinds_replaced_dirs_and_unmounts_deleted() {
        let temp = tempfile::tempdir_in("/tmp").unwrap();
        let stores_root = temp.path().join("memory-stores");

        // Starts cleanly even before `stores_root` exists on disk.
        let fs = build_multi_domain_memory_fs(&stores_root).unwrap();
        let shell = Shell::new(InProcessTransport::new(fs));
        assert_eq!(shell.ls("/").await.unwrap(), ["recall"]);
        assert_eq!(shell.cat("/recall/empty").await.unwrap(), b"[]");

        // Create domains after startup and verify immediate discovery.
        let personal_dir = stores_root.join("personal");
        let project_dir = stores_root.join("project/alpha");
        let app_dir = stores_root.join("app/slowpage");
        for dir in [&personal_dir, &project_dir, &app_dir] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(personal_dir.join("USER.md"), "v1 personal\n").unwrap();
        std::fs::write(project_dir.join("ARCH.md"), "alpha arch\n").unwrap();
        std::fs::write(app_dir.join("PREFS.md"), "slowpage prefs\n").unwrap();

        let mut domains = shell.ls("/").await.unwrap();
        domains.sort();
        assert_eq!(
            domains,
            vec!["app:slowpage", "personal", "project:alpha", "recall"]
        );
        assert_eq!(
            String::from_utf8(shell.cat("/personal/USER.md").await.unwrap()).unwrap(),
            "v1 personal\n"
        );
        assert_eq!(
            String::from_utf8(shell.cat("/project:alpha/ARCH.md").await.unwrap()).unwrap(),
            "alpha arch\n"
        );
        assert_eq!(
            String::from_utf8(shell.cat("/app:slowpage/PREFS.md").await.unwrap()).unwrap(),
            "slowpage prefs\n"
        );

        // Replace `personal` with a fresh directory at the same path (new inode).
        std::fs::remove_dir_all(&personal_dir).unwrap();
        std::fs::create_dir_all(&personal_dir).unwrap();
        std::fs::write(personal_dir.join("USER.md"), "v2 replaced\n").unwrap();
        assert_eq!(
            String::from_utf8(shell.cat("/personal/USER.md").await.unwrap()).unwrap(),
            "v2 replaced\n"
        );

        // Remove `project/alpha` and confirm immediate unmount.
        std::fs::remove_dir_all(&project_dir).unwrap();
        let mut remaining = shell.ls("/").await.unwrap();
        remaining.sort();
        assert_eq!(remaining, vec!["app:slowpage", "personal", "recall"]);
        assert_eq!(
            shell.cat("/project:alpha/ARCH.md").await.unwrap_err(),
            ErrorCode::NotFound
        );

        // Direct writes fail closed.
        assert_eq!(
            shell.write("/personal/USER.md", b"nope").await.unwrap_err(),
            ErrorCode::NoAccess
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fails_closed_when_domain_or_stores_root_becomes_symlink() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir_in("/tmp").unwrap();
        let stores_root = temp.path().join("memory-stores");
        let outside = temp.path().join("outside");
        std::fs::create_dir_all(stores_root.join("default")).unwrap();
        std::fs::create_dir_all(stores_root.join("personal")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(stores_root.join("default/MEMORY.md"), "safe\n").unwrap();
        std::fs::write(stores_root.join("personal/USER.md"), "ok\n").unwrap();
        std::fs::write(outside.join("SECRET.md"), "secret\n").unwrap();

        let fs = build_multi_domain_memory_fs(&stores_root).unwrap();
        let shell = Shell::new(InProcessTransport::new(fs));
        assert_eq!(
            String::from_utf8(shell.cat("/personal/USER.md").await.unwrap()).unwrap(),
            "ok\n"
        );

        // Replacing one domain directory with a symlink unmounts that domain cleanly.
        std::fs::remove_dir_all(stores_root.join("personal")).unwrap();
        symlink(&outside, stores_root.join("personal")).unwrap();
        assert_eq!(
            shell.cat("/personal/SECRET.md").await.unwrap_err(),
            ErrorCode::NotFound
        );
        assert_eq!(
            String::from_utf8(shell.cat("/default/MEMORY.md").await.unwrap()).unwrap(),
            "safe\n"
        );

        // Replacing `stores_root` itself with a symlink fails closed across the whole projection.
        std::fs::remove_dir_all(&stores_root).unwrap();
        symlink(&outside, &stores_root).unwrap();
        assert_eq!(shell.ls("/").await.unwrap_err(), ErrorCode::Io);
    }
}

#[cfg(test)]
#[path = "local_memory/recall_tests.rs"]
mod recall_tests;

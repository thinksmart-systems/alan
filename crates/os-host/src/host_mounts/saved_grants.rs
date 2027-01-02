//! Host-owned saved project delegation grant store and identity revalidation.
//!
//! Saved grants live strictly in System Store (`services/host-mount/grants.json`),
//! never auto-discovered from repository files. Each grant binds a canonical directory
//! path + persistent filesystem identity + monotonic revision and rejects symlinks,
//! directory replacements, or revoked revisions before activation.

use std::collections::BTreeMap;
use std::fs::File;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use alan_agent_engine::GitPushDelegationScope;
use alan_agent_engine::tools::SandboxSpec;
use alan_kernel::Pid;
use alan_service_manager::{HostMountAccess, HostMountGrantRecord, HostMountService};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

#[path = "directory_identity.rs"]
mod directory_identity;

use super::native_export_checked;
use super::secret_guard::ensure_host_path_not_layer1_excluded;

const STORE_VERSION: u32 = 1;

/// Runtime grant ID suffix used when a `ReadWrite` saved grant is activated
/// in narrowed `ReadOnly` mode so concurrent `:ro` and `:rw` processes never collide.
pub(crate) const NARROWED_READ_ONLY_SUFFIX: &str = ".ro";

pub(crate) fn narrowed_read_only_grant_id(id: &str) -> String {
    format!("{id}{NARROWED_READ_ONLY_SUFFIX}")
}

/// Revoke a live Host mount grant and any narrowed read-only runtime projection
/// derived from the same saved grant.
pub(crate) fn revoke_live_grant_and_narrowed(
    service: &HostMountService,
    grant_id: &str,
    actor: &str,
) -> Result<()> {
    let primary = service.revoke(grant_id, actor);
    let narrowed = service.revoke(&narrowed_read_only_grant_id(grant_id), actor);
    match (primary, narrowed) {
        (Ok(()), _) | (_, Ok(())) => Ok(()),
        (Err(err), Err(_)) => Err(err),
    }
}

/// Narrow ordinary `git push` rule saved inside a project delegation grant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedGitPushRule {
    /// Allowed git remote name (`None` defaults to `"origin"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    /// Allowed exact branch names or trailing-`*` prefix patterns (e.g. `"feat/*"`).
    pub branches: Vec<String>,
}

/// Persisted Host-side standing project delegation grant record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedProjectGrantRecord {
    pub id: String,
    pub label: String,
    pub namespace_path: String,
    pub canonical_path: PathBuf,
    pub dev: u64,
    pub ino: u64,
    /// Filesystem-issued identity captured by explicit authorization. Absent in legacy records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory_id: Option<Vec<u8>>,
    pub access: HostMountAccess,
    pub revision: u64,
    pub revoked: bool,
    pub created_at_ms: u128,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at_ms: Option<u128>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub git_push_rules: Vec<SavedGitPushRule>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedGrantStoreFile {
    version: u32,
    grants: BTreeMap<String, SavedProjectGrantRecord>,
}

impl Default for SavedGrantStoreFile {
    fn default() -> Self {
        Self {
            version: STORE_VERSION,
            grants: BTreeMap::new(),
        }
    }
}

/// System-Store-backed persistence for explicit standing Host Mount delegations.
#[derive(Clone, Debug)]
pub struct SavedProjectGrantStore {
    path: PathBuf,
}

impl SavedProjectGrantStore {
    /// Open the default System Store saved-grant file (`services/host-mount/grants.json`).
    pub fn system() -> Result<Self> {
        Ok(Self {
            path: crate::SystemStorePaths::detect()?.host_mount_grants()?,
        })
    }

    /// Open a saved-grant file at an explicit app-owned path (for tests/isolated hosts).
    pub fn from_path(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Save or update an explicit standing project delegation grant after validating
    /// the persistent identity of the non-symlink directory.
    pub fn save_grant(
        &self,
        id: &str,
        host_path: &Path,
        access: HostMountAccess,
        label: Option<&str>,
        git_push_rules: Vec<SavedGitPushRule>,
    ) -> Result<SavedProjectGrantRecord> {
        validate_grant_id(id)?;
        validate_git_push_rules(&git_push_rules)?;

        let root = inspect_non_symlink_directory(host_path)?;
        ensure_host_path_not_layer1_excluded(
            &root.path,
            &SandboxSpec::default_sensitive_read_denylist(),
        )?;
        let canonical_path = root.path;
        let label = label
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                canonical_path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(id)
                    .to_string()
            });
        let namespace_path = format!("/mnt/grants/{id}");

        self.update(|file| {
            let revision = file
                .grants
                .get(id)
                .map_or(0, |old| old.revision)
                .checked_add(1)
                .context("saved grant revision exhausted")?;
            let record = SavedProjectGrantRecord {
                id: id.to_string(),
                label,
                namespace_path,
                canonical_path,
                dev: root.meta.dev(),
                ino: root.meta.ino(),
                directory_id: Some(root.id),
                access,
                revision,
                revoked: false,
                created_at_ms: now_ms(),
                revoked_at_ms: None,
                git_push_rules,
            };
            file.grants.insert(id.to_string(), record.clone());
            Ok(record)
        })
    }

    /// Return all saved project delegation grants ordered by grant id.
    pub fn list_grants(&self) -> Result<Vec<SavedProjectGrantRecord>> {
        let file = self.load()?;
        Ok(file.grants.into_values().collect())
    }

    /// Look up one saved grant record without modifying it.
    pub fn get_grant(&self, id: &str) -> Result<SavedProjectGrantRecord> {
        let file = self.load()?;
        file.grants
            .get(id)
            .cloned()
            .with_context(|| format!("unknown saved project grant `{id}`"))
    }

    /// Instantly revoke a saved grant by bumping revision and setting `revoked = true`.
    pub fn revoke_grant(&self, id: &str) -> Result<SavedProjectGrantRecord> {
        self.update(|file| {
            let record = file
                .grants
                .get_mut(id)
                .with_context(|| format!("unknown saved project grant `{id}`"))?;
            if !record.revoked {
                record.revoked = true;
                record.revision = record
                    .revision
                    .checked_add(1)
                    .context("saved grant revision exhausted")?;
                record.revoked_at_ms = Some(now_ms());
            }
            Ok(record.clone())
        })
    }

    /// Validate the saved authorization before replay.
    pub fn revalidate_grant(&self, id: &str) -> Result<SavedProjectGrantRecord> {
        Ok(self.validated_directory(id)?.0)
    }

    fn validated_directory(&self, id: &str) -> Result<(SavedProjectGrantRecord, File)> {
        let record = self.get_grant(id)?;
        ensure!(
            !record.revoked,
            "saved project grant `{id}` has been revoked"
        );
        let expected = record.directory_id.as_ref().with_context(|| {
            format!("saved project grant `{id}` predates persistent directory identity; authorize it again")
        })?;
        let root = inspect_non_symlink_directory(&record.canonical_path)
            .with_context(|| format!("validate saved project grant `{id}`"))?;
        ensure!(
            record.canonical_path == root.path
                && record.dev == root.meta.dev()
                && record.ino == root.meta.ino()
                && *expected == root.id,
            "saved project grant `{id}` directory identity mismatch; authorize it again"
        );
        Ok((record, root.file))
    }

    /// Open a checked, read-only view for owner-side artifact inspection.
    /// The saved grant supplies the same directory identity and policy as activation.
    pub fn read_only_tree_at_revision(
        &self,
        id: &str,
        revision: u64,
    ) -> Result<alan_ap::InProcessTransport> {
        let _guard = self.lock()?;
        let (grant, directory) = self.validated_directory(id)?;
        ensure!(grant.revision == revision, "saved grant changed");
        Ok(native_export_checked(
            &grant.namespace_path,
            &grant.canonical_path,
            HostMountAccess::ReadOnly,
            Some(&directory),
        )?
        .file_tree())
    }

    /// Revalidate and activate a saved grant onto a running Process in `HostMountService`.
    pub fn activate_grant_for_process(
        &self,
        id: &str,
        service: &HostMountService,
        pid: Pid,
    ) -> Result<HostMountGrantRecord> {
        self.activate_at_revision(id, None, service, pid)
    }

    pub(crate) fn activate_at_revision(
        &self,
        id: &str,
        revision: Option<u64>,
        service: &HostMountService,
        pid: Pid,
    ) -> Result<HostMountGrantRecord> {
        self.activate_at_revision_with_access(id, revision, None, service, pid)
    }

    pub(crate) fn activate_at_revision_with_access(
        &self,
        id: &str,
        revision: Option<u64>,
        requested_access: Option<HostMountAccess>,
        service: &HostMountService,
        pid: Pid,
    ) -> Result<HostMountGrantRecord> {
        let _guard = self.lock()?;
        let (grant, directory) = self.validated_directory(id)?;
        ensure!(
            revision.is_none_or(|r| r == grant.revision),
            "saved grant changed before activation"
        );
        let effective_access = match (grant.access, requested_access) {
            (HostMountAccess::ReadOnly, Some(HostMountAccess::ReadWrite)) => {
                anyhow::bail!(
                    "saved project grant `{id}` is read-only and cannot authorize read_write access"
                );
            }
            (saved, None) => saved,
            (_, Some(requested)) => requested,
        };
        let export = native_export_checked(
            &grant.namespace_path,
            &grant.canonical_path,
            effective_access,
            Some(&directory),
        )?;
        let runtime_grant_id = if effective_access != grant.access {
            narrowed_read_only_grant_id(&grant.id)
        } else {
            grant.id.clone()
        };
        let scopes = if effective_access == HostMountAccess::ReadWrite {
            grant
                .git_push_rules
                .iter()
                .map(|rule| GitPushDelegationScope {
                    grant_id: runtime_grant_id.clone(),
                    namespace_root: PathBuf::from(&grant.namespace_path),
                    remote: rule.remote.clone(),
                    branches: rule.branches.clone(),
                })
                .collect()
        } else {
            Vec::new()
        };
        service.grant_direct_with_scopes(
            pid,
            runtime_grant_id,
            grant.label,
            grant.namespace_path,
            effective_access,
            export,
            format!("saved-grant-rev-{}", grant.revision),
            scopes,
        )
    }

    fn load(&self) -> Result<SavedGrantStoreFile> {
        match File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.path)
        {
            Ok(file) => {
                ensure!(file.metadata()?.is_file(), "invalid saved grant file");
                let parsed: SavedGrantStoreFile =
                    serde_json::from_reader(std::io::BufReader::new(file)).with_context(|| {
                        format!("parse saved grants at {}", self.path.display())
                    })?;
                ensure!(
                    parsed.version == STORE_VERSION,
                    "unsupported saved grant store version {}",
                    parsed.version
                );
                Ok(parsed)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                Ok(SavedGrantStoreFile::default())
            }
            Err(err) => {
                Err(err).with_context(|| format!("read saved grants at {}", self.path.display()))
            }
        }
    }

    // A lock on the JSON inode would stop serializing writers after the first
    // rename. Keep a stable lock file across publication and live activation.
    fn lock(&self) -> Result<File> {
        let dir = self.path.parent().context("missing grant directory")?;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        ensure!(
            std::fs::symlink_metadata(dir)?.is_dir(),
            "invalid grant directory"
        );
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.path.with_extension("lock"))?;
        let meta = lock.metadata()?;
        ensure!(
            meta.is_file() && meta.mode() & 0o077 == 0,
            "invalid grant lock file"
        );
        lock.lock()?;
        Ok(lock)
    }

    fn update(
        &self,
        change: impl FnOnce(&mut SavedGrantStoreFile) -> Result<SavedProjectGrantRecord>,
    ) -> Result<SavedProjectGrantRecord> {
        let _guard = self.lock()?;
        let mut file = self.load()?;
        let record = change(&mut file)?;
        self.persist(&file)?;
        Ok(record)
    }

    fn persist(&self, file: &SavedGrantStoreFile) -> Result<()> {
        let dir = self.path.parent().context("missing grant directory")?;
        let mut staged = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(&mut staged, file).context("serialize saved grants")?;
        staged.as_file().sync_all()?;
        staged.persist(&self.path).context("replace saved grants")?;
        File::open(dir)?.sync_all()?;
        Ok(())
    }
}

fn validate_grant_id(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty()
            && id.len() <= 64
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
        "invalid grant id `{id}`; use 1..=64 ASCII alphanumeric, `-`, or `_` characters"
    );
    Ok(())
}

fn validate_git_push_rules(rules: &[SavedGitPushRule]) -> Result<()> {
    for rule in rules {
        if let Some(remote) = rule.remote.as_deref() {
            ensure!(
                !remote.trim().is_empty() && !remote.contains('/'),
                "invalid delegated git remote `{remote}`"
            );
        }
        ensure!(
            !rule.branches.is_empty()
                && rule
                    .branches
                    .iter()
                    .all(|branch| !branch.trim().is_empty() && !branch.starts_with('*')),
            "delegated git push rules require explicit branch names or trailing-`*` prefixes"
        );
    }
    Ok(())
}

struct InspectedDirectory {
    path: PathBuf,
    file: File,
    meta: std::fs::Metadata,
    id: Vec<u8>,
}

fn inspect_non_symlink_directory(path: &Path) -> Result<InspectedDirectory> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
        .with_context(|| format!("open non-symlink directory {}", path.display()))?;
    let meta = file.metadata()?;
    let canonical = dunce::canonicalize(path)?;
    let current = std::fs::symlink_metadata(&canonical)?;
    ensure!(
        current.is_dir() && current.dev() == meta.dev() && current.ino() == meta.ino(),
        "host grant directory {} changed during validation",
        path.display()
    );
    let id = directory_identity::read(&file)
        .with_context(|| format!("obtain persistent identity for {}", path.display()))?;
    Ok(InspectedDirectory {
        path: canonical,
        file,
        meta,
        id,
    })
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

#[cfg(test)]
mod tests {
    use super::*;
    use alan_agent_engine::tools::ToolExecutionAuthority;
    use std::sync::Arc;

    #[test]
    fn concurrent_grant_updates_are_private_serialized_and_recover_after_failure() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let path = home.path().join("delegations/grants.json");
        let store = SavedProjectGrantStore::from_path(&path);
        let barrier = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for i in 0..8 {
                let work = work.path();
                let store = &store;
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();
                    let id = format!("test-{i}");
                    store
                        .save_grant(&id, work, HostMountAccess::ReadOnly, None, vec![])
                        .unwrap();
                    if i % 2 == 0 {
                        store.revoke_grant(&id).unwrap();
                    }
                });
            }
        });
        let records = store.list_grants().unwrap();
        assert_eq!(records.len(), 8);
        assert_eq!(
            records
                .iter()
                .filter(|g| g.revoked && g.revision == 2)
                .count(),
            4
        );
        let parent = path.parent().unwrap();
        assert_eq!(parent.metadata().unwrap().mode() & 0o777, 0o700);
        for file in [path.clone(), path.with_extension("lock")] {
            assert_eq!(file.metadata().unwrap().mode() & 0o777, 0o600);
        }
        let before = std::fs::read(&path).unwrap();
        assert!(store.revoke_grant("missing").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(store.revoke_grant("test-0").unwrap().revision, 2);
        // A rejected atomic rename must not leak its unique staging file.
        let blocked = parent.join("blocked.json");
        std::fs::create_dir(&blocked).unwrap();
        assert!(
            SavedProjectGrantStore::from_path(&blocked)
                .persist(&SavedGrantStoreFile::default())
                .is_err()
        );
        std::fs::remove_dir(blocked).unwrap();
        assert_eq!(std::fs::read_dir(parent).unwrap().count(), 2);
        std::fs::write(&path, b"{").unwrap();
        assert!(store.revoke_grant("test-1").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"{");
        std::fs::write(&path, before).unwrap();
        assert_eq!(store.revoke_grant("test-1").unwrap().revision, 2);
    }

    #[test]
    fn saved_grant_requires_a_matching_persistent_id_even_when_path_dev_and_inode_match() {
        let work = tempfile::tempdir().unwrap();
        let store = SavedProjectGrantStore::from_path(work.path().join("grants.json"));
        let save = || {
            store.save_grant(
                "project",
                work.path(),
                HostMountAccess::ReadOnly,
                None,
                vec![],
            )
        };
        save().unwrap();
        std::fs::write(work.path().join("edited.txt"), "ordinary edit").unwrap();
        assert!(store.revalidate_grant("project").is_ok());

        let mut file = store.load().unwrap();
        file.grants
            .get_mut("project")
            .unwrap()
            .directory_id
            .as_mut()
            .unwrap()[0] ^= 1;
        store.persist(&file).unwrap();
        assert!(store.revalidate_grant("project").is_err());

        // An older store has no identity field. Keep the record manageable, but require renewal.
        file.grants.get_mut("project").unwrap().directory_id = None;
        store.persist(&file).unwrap();
        assert!(store.get_grant("project").unwrap().directory_id.is_none());
        assert!(store.revalidate_grant("project").is_err());
        assert!(store.revoke_grant("project").unwrap().revoked);
        let renewed = save().unwrap();
        assert_eq!(store.revalidate_grant("project").unwrap(), renewed);
        assert_eq!(renewed.revision, 3);
    }

    #[test]
    fn changed_revision_cannot_redirect_a_scoped_session() {
        let root = tempfile::tempdir().unwrap();
        let store = SavedProjectGrantStore::from_path(root.path().join("grants.json"));
        let work = root.path().join("work");
        std::fs::create_dir(&work).unwrap();
        let saved = store
            .save_grant("work", &work, HostMountAccess::ReadWrite, None, vec![])
            .unwrap();
        let service = HostMountService::new(Arc::new(super::super::NativeHostMountExportAdapter));
        let current = store
            .save_grant("work", &work, HostMountAccess::ReadWrite, None, vec![])
            .unwrap();
        for n in [11, 12] {
            let pid = Pid::new(n);
            service.register_process(
                pid,
                alan_kernel::LiveNamespace::new(alan_kernel::Namespace::new()),
            );
            assert!(
                store
                    .activate_at_revision("work", Some(saved.revision), &service, pid)
                    .is_err()
            );
            assert!(!service.process_holds_grant(pid, "work"));
            let grant = store
                .activate_at_revision("work", Some(current.revision), &service, pid)
                .unwrap();
            assert_eq!(grant.namespace_path, "/mnt/grants/work");
            assert!(service.process_holds_grant(pid, &grant.id));
        }
    }

    #[test]
    fn saved_grant_export_must_match_the_validated_directory() {
        let validated = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let root = File::open(validated.path()).unwrap();
        assert!(
            native_export_checked(
                "/mnt/project",
                other.path(),
                HostMountAccess::ReadOnly,
                Some(&root)
            )
            .is_err()
        );
    }

    #[test]
    fn saved_grant_revalidates_inode_rejects_replacement_and_revokes_instantly() {
        let store_dir = tempfile::tempdir().unwrap();
        let store = SavedProjectGrantStore::from_path(store_dir.path().join("grants.json"));

        let work = tempfile::tempdir().unwrap();
        let repo = work.path().join("repo");
        std::fs::create_dir(&repo).unwrap();

        let saved = store
            .save_grant(
                "repo",
                &repo,
                HostMountAccess::ReadWrite,
                Some("Repo"),
                vec![SavedGitPushRule {
                    remote: Some("origin".to_string()),
                    branches: vec!["feat/*".to_string()],
                }],
            )
            .unwrap();
        assert_eq!(saved.revision, 1);
        assert!(!saved.revoked);

        // Live ServiceManager HostMountService projection activates cleanly.
        let service = HostMountService::new(Arc::new(super::super::NativeHostMountExportAdapter));
        let pid = Pid::new(42);
        let ns = alan_kernel::LiveNamespace::new(alan_kernel::Namespace::new());
        service.register_process(pid, ns);
        let active = store
            .activate_grant_for_process("repo", &service, pid)
            .unwrap();
        assert!(active.active);
        assert_eq!(service.git_push_delegations(42).len(), 1);
        assert_eq!(
            service.project_knowledge_roots(42),
            vec![PathBuf::from("/mnt/grants/repo")]
        );

        // Instant revocation drops live mount, git_push delegations, and project knowledge roots.
        service.revoke("repo", "operator").unwrap();
        assert!(service.git_push_delegations(42).is_empty());
        assert!(service.project_knowledge_roots(42).is_empty());

        let revoked = store.revoke_grant("repo").unwrap();
        assert!(revoked.revoked);
        assert!(store.revalidate_grant("repo").is_err());

        // Directory replacement with same path fails inode/dev revalidation even if re-saved earlier.
        let replaced = tempfile::tempdir().unwrap();
        let dir_b = replaced.path().join("swap");
        std::fs::create_dir(&dir_b).unwrap();
        store
            .save_grant("swap", &dir_b, HostMountAccess::ReadOnly, None, Vec::new())
            .unwrap();
        std::fs::remove_dir(&dir_b).unwrap();
        std::fs::create_dir(&dir_b).unwrap();
        assert!(
            store.revalidate_grant("swap").is_err(),
            "replaced directory must fail inode/identity revalidation"
        );

        // Symlink grant root is rejected on save.
        #[cfg(unix)]
        {
            let link_path = work.path().join("link-repo");
            std::os::unix::fs::symlink(&repo, &link_path).unwrap();
            assert!(
                store
                    .save_grant(
                        "link",
                        &link_path,
                        HostMountAccess::ReadOnly,
                        None,
                        Vec::new()
                    )
                    .is_err()
            );
        }
    }
}

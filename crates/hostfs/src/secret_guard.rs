//! Layer 2 filename-pattern redaction and single-use read overrides for `HostDirFs`.
//!
//! Layer 1 structural exclusions (hidden from `readdir`, `NoAccess` on `walk`,
//! non-escalatable) live in [`crate::HostDirPolicy`]. Layer 2 secret-named files
//! stay visible in `readdir` and `stat` so callers do not hallucinate missing
//! configuration, while `open`/`read` fail closed with
//! [`alan_ap::ErrorCode::SecretRedacted`] unless an explicit single-use,
//! non-persistent human override has been issued for that exact file.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::os::unix::fs::MetadataExt;
use std::time::Duration;

use alan_ap::{ErrorCode, Offset};

use crate::policy::component_matches;
use crate::{
    HostDirFs, HostDirPolicy, HostDirState, HostEntryKind, HostFileIdentity, HostHandle,
    validate_rel,
};

/// Hard upper bound for one human-approved single-use Layer 2 secret read (1 MiB).
pub const MAX_SINGLE_USE_SECRET_READ_BYTES: u64 = 1024 * 1024;

/// Return `true` when `name` matches a Layer 2 secret filename pattern:
/// `.env`, `.env.*` (excluding `.env.example`, `.env.sample`, `.env.template`),
/// `*.pem`, `*.key`, `*.p12`, or `*credentials*.json`.
pub fn is_layer2_secret_filename(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower == ".env" {
        return true;
    }
    if lower.starts_with(".env.") {
        return !matches!(
            lower.as_str(),
            ".env.example" | ".env.sample" | ".env.template"
        );
    }
    if lower.ends_with(".pem") || lower.ends_with(".key") || lower.ends_with(".p12") {
        return true;
    }
    lower.ends_with(".json") && lower.contains("credentials")
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SingleUseSecretPermit {
    rel: Vec<String>,
    identity: HostFileIdentity,
}

/// Volatile in-memory permits for explicit single-use Layer 2 file reads.
///
/// Permits are never persisted, never widen to sibling files, and are consumed
/// atomically on the first matching `open(OpenMode::Read)`.
#[derive(Default)]
pub(crate) struct SingleUseSecretReads {
    permits: Vec<SingleUseSecretPermit>,
}

impl SingleUseSecretReads {
    pub(crate) fn grant(&mut self, rel: Vec<String>, identity: HostFileIdentity) {
        self.permits
            .retain(|existing| !rel_matches(&existing.rel, &rel));
        self.permits.push(SingleUseSecretPermit { rel, identity });
    }

    pub(crate) fn has_permit(&self, rel: &[String]) -> bool {
        self.permits
            .iter()
            .any(|permit| rel_matches(&permit.rel, rel))
    }

    pub(crate) fn take_matching(
        &mut self,
        rel: &[String],
        metadata: &std::fs::Metadata,
    ) -> Option<ActiveSecretRead> {
        let index = self
            .permits
            .iter()
            .position(|permit| rel_matches(&permit.rel, rel))?;
        let permit = self.permits.swap_remove(index);
        if metadata.is_file() && HostFileIdentity::from_metadata(metadata) == permit.identity {
            Some(ActiveSecretRead {
                identity: permit.identity,
                max_bytes: MAX_SINGLE_USE_SECRET_READ_BYTES,
            })
        } else {
            None
        }
    }

    pub(crate) fn clear(&mut self) {
        self.permits.clear();
    }
}

/// Single-use read override bound to one already-opened `HostFid`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ActiveSecretRead {
    identity: HostFileIdentity,
    max_bytes: u64,
}

impl ActiveSecretRead {
    pub(crate) fn matches_metadata(self, metadata: &std::fs::Metadata) -> bool {
        metadata.is_file() && HostFileIdentity::from_metadata(metadata) == self.identity
    }

    pub(crate) fn bounded_read_count(self, offset: Offset, count: u32) -> u32 {
        let remaining = self.max_bytes.saturating_sub(offset);
        u32::try_from(remaining.min(u64::from(count))).unwrap_or(count)
    }
}

impl HostDirFs {
    /// Whether `rel` falls under a Layer 1 structural exclusion for this export.
    pub fn is_layer1_excluded(&self, rel: &[String]) -> bool {
        self.policy.is_read_denied(rel)
    }

    /// Whether `rel` matches Layer 2 filename-pattern redaction for this export.
    pub fn is_layer2_redacted(&self, rel: &[String]) -> bool {
        self.policy.is_layer2_redacted(rel)
    }

    /// Authorize one bounded, non-persistent read of a specific Layer 2 file.
    ///
    /// Layer 1 exclusions, symlinks, directories, missing files, and non-Layer-2
    /// paths fail closed without recording any permit.
    pub fn grant_single_use_secret_read(&self, rel: &[String]) -> Result<(), ErrorCode> {
        validate_rel(rel)?;
        let mut state = self.live_state()?;
        self.policy.check_read(rel)?;
        if !self.policy.is_layer2_redacted(rel) {
            return Err(ErrorCode::BadRequest);
        }
        let handle = self.existing_handle(rel)?;
        if !handle.metadata.is_file() {
            return Err(ErrorCode::BadRequest);
        }
        state.secret_reads.grant(
            rel.to_vec(),
            HostFileIdentity::from_metadata(&handle.metadata),
        );
        Ok(())
    }
}

pub(crate) fn authorize_open_read_layer2(
    fs: &HostDirFs,
    state: &mut HostDirState,
    rel: &[String],
) -> Result<(HostHandle, Option<ActiveSecretRead>), ErrorCode> {
    if fs.policy.is_layer2_redacted(rel) && fs.entry_kind_for_rel(rel)? == HostEntryKind::File {
        if !state.secret_reads.has_permit(rel) {
            return Err(ErrorCode::SecretRedacted);
        }
        let handle = fs.existing_handle(rel)?;
        let permit = state
            .secret_reads
            .take_matching(rel, &handle.metadata)
            .ok_or(ErrorCode::SecretRedacted)?;
        return Ok((handle, Some(permit)));
    }
    Ok((fs.existing_handle(rel)?, None))
}

pub(crate) fn authorize_read_layer2(
    policy: &HostDirPolicy,
    rel: &[String],
    metadata: &std::fs::Metadata,
    permit: Option<ActiveSecretRead>,
    offset: Offset,
    count: u32,
) -> Result<u32, ErrorCode> {
    if metadata.is_file() && policy.is_layer2_redacted(rel) {
        let permit = permit
            .filter(|permit| permit.matches_metadata(metadata))
            .ok_or(ErrorCode::SecretRedacted)?;
        return Ok(permit.bounded_read_count(offset, count));
    }
    Ok(count)
}

pub(crate) fn map_open_error(error: std::io::Error) -> ErrorCode {
    match error.raw_os_error() {
        Some(code) if code == libc::ENOENT => ErrorCode::NotFound,
        Some(code) if code == libc::ENOTDIR => ErrorCode::NotDirectory,
        Some(code) if code == libc::ELOOP => ErrorCode::NoAccess,
        Some(code) if code == libc::EACCES || code == libc::EPERM => ErrorCode::NoAccess,
        _ => ErrorCode::Io,
    }
}

pub(crate) fn map_create_error(error: std::io::Error) -> ErrorCode {
    match error.raw_os_error() {
        Some(code) if code == libc::EEXIST => ErrorCode::BadRequest,
        Some(code) if code == libc::ENOENT => ErrorCode::NotFound,
        Some(code) if code == libc::ENOTDIR => ErrorCode::NotDirectory,
        Some(code) if code == libc::ELOOP => ErrorCode::NoAccess,
        Some(code) if code == libc::EACCES || code == libc::EPERM => ErrorCode::NoAccess,
        _ => ErrorCode::Io,
    }
}

pub(crate) fn map_remove_error(error: std::io::Error) -> ErrorCode {
    match error.raw_os_error() {
        Some(code) if code == libc::ENOENT => ErrorCode::NotFound,
        Some(code) if code == libc::ENOTDIR => ErrorCode::NotDirectory,
        Some(code) if code == libc::EACCES || code == libc::EPERM => ErrorCode::NoAccess,
        _ => ErrorCode::Io,
    }
}

fn rel_matches(left: &[String], right: &[String]) -> bool {
    left.len() == right.len() && left.iter().zip(right).all(|(a, b)| component_matches(a, b))
}

pub(crate) fn qid_path(metadata: &std::fs::Metadata) -> u64 {
    let mut hasher = DefaultHasher::new();
    metadata.dev().hash(&mut hasher);
    metadata.ino().hash(&mut hasher);
    hasher.finish()
}

pub(crate) fn qid_path_from_stat(stat: &libc::stat) -> u64 {
    let mut hasher = DefaultHasher::new();
    stat.st_dev.hash(&mut hasher);
    stat.st_ino.hash(&mut hasher);
    hasher.finish()
}

pub(crate) fn qid_path_for_rel(rel: &[String]) -> u64 {
    let mut hasher = DefaultHasher::new();
    rel.hash(&mut hasher);
    hasher.finish()
}

pub(crate) fn qid_version_from_duration(duration: Duration) -> u32 {
    let mut hasher = DefaultHasher::new();
    duration.as_secs().hash(&mut hasher);
    duration.subsec_nanos().hash(&mut hasher);
    hasher.finish() as u32
}

pub(crate) fn slice(bytes: &[u8], offset: Offset, count: u32) -> Vec<u8> {
    let start = (offset as usize).min(bytes.len());
    let end = bytes.len().min(start + count as usize);
    bytes[start..end].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HostDirAccess, HostDirPolicy};
    use alan_ap::{Fid, FileServer, OpenMode};

    #[test]
    fn layer2_filename_pattern_matches_secrets_and_allows_templates() {
        for redacted in [
            ".env",
            ".ENV",
            ".env.local",
            ".env.production",
            ".env.staging",
            ".env.example.local",
            "server.pem",
            "CERT.PEM",
            "private.key",
            "tls.KEY",
            "keystore.p12",
            "credentials.json",
            "gcp_credentials.json",
            "service-account-credentials-prod.JSON",
            "application_default_credentials.json",
        ] {
            assert!(
                is_layer2_secret_filename(redacted),
                "{redacted} must match Layer 2 secret redaction"
            );
        }

        for allowed in [
            ".env.example",
            ".env.sample",
            ".env.template",
            ".ENV.EXAMPLE",
            ".ENV.SAMPLE",
            ".ENV.TEMPLATE",
            "README.md",
            "config.json",
            "Cargo.toml",
            "credentials.txt",
            "key.txt",
            "pem.rs",
            "my.env",
        ] {
            assert!(
                !is_layer2_secret_filename(allowed),
                "{allowed} must remain readable without Layer 2 redaction"
            );
        }
    }

    #[tokio::test]
    async fn layer2_files_are_visible_in_readdir_fail_open_redacted_and_single_use_override_does_not_persist()
     {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::write(root.join(".env"), "SECRET_TOKEN=alpha\n").unwrap();
        std::fs::write(root.join(".env.local"), "LOCAL_SECRET=beta\n").unwrap();
        std::fs::write(root.join(".env.example"), "SECRET_TOKEN=example\n").unwrap();
        std::fs::write(root.join(".env.sample"), "SECRET_TOKEN=sample\n").unwrap();
        std::fs::write(root.join(".env.template"), "SECRET_TOKEN=template\n").unwrap();
        std::fs::write(root.join("private.key"), "PRIVATE_KEY\n").unwrap();
        std::fs::write(root.join("cert.pem"), "CERT_PEM\n").unwrap();
        std::fs::write(root.join("bundle.p12"), "BUNDLE_P12\n").unwrap();
        std::fs::write(root.join("gcp_credentials.json"), "{\"key\":\"secret\"}\n").unwrap();
        std::fs::write(root.join("config.json"), "{\"public\":true}\n").unwrap();

        let policy = HostDirPolicy::for_host_mount(root, &[], &[".git", ".alan", ".agents"]);
        let fs = HostDirFs::new(root, HostDirAccess::ReadWrite)
            .unwrap()
            .with_policy(policy);

        // 1. All Layer 2 files stay visible in directory listing.
        let listing = String::from_utf8(fs.read(Fid::ROOT, 0, 4096).await.unwrap()).unwrap();
        let names: Vec<&str> = listing.lines().collect();
        for expected in [
            ".env",
            ".env.local",
            ".env.example",
            ".env.sample",
            ".env.template",
            "private.key",
            "cert.pem",
            "bundle.p12",
            "gcp_credentials.json",
            "config.json",
        ] {
            assert!(names.contains(&expected), "readdir missing {expected}");
        }

        // 2. Template and ordinary files read normally.
        for (fid_id, name, expected) in [
            (1, ".env.example", b"SECRET_TOKEN=example\n".as_slice()),
            (2, ".env.sample", b"SECRET_TOKEN=sample\n".as_slice()),
            (3, ".env.template", b"SECRET_TOKEN=template\n".as_slice()),
            (4, "config.json", b"{\"public\":true}\n".as_slice()),
        ] {
            let fid = Fid::new(fid_id);
            fs.walk(Fid::ROOT, fid, &[name.to_string()]).await.unwrap();
            fs.open(fid, OpenMode::Read).await.unwrap();
            assert_eq!(fs.read(fid, 0, 256).await.unwrap(), expected);
            fs.clunk(fid).await.unwrap();
        }

        // 3. Layer 2 secret files walk & stat cleanly, but fail open(Read/ReadWrite) as SecretRedacted.
        for (idx, name) in [
            ".env",
            ".env.local",
            "private.key",
            "cert.pem",
            "bundle.p12",
            "gcp_credentials.json",
        ]
        .into_iter()
        .enumerate()
        {
            let fid = Fid::new(10 + idx as u64);
            fs.walk(Fid::ROOT, fid, &[name.to_string()]).await.unwrap();
            assert_eq!(fs.stat(fid).await.unwrap().name, name);
            assert_eq!(
                fs.open(fid, OpenMode::Read).await,
                Err(ErrorCode::SecretRedacted),
                "{name} must fail open(Read) with SecretRedacted"
            );
            assert_eq!(
                fs.open(fid, OpenMode::ReadWrite).await,
                Err(ErrorCode::SecretRedacted),
                "{name} must fail open(ReadWrite) with SecretRedacted"
            );
            fs.clunk(fid).await.unwrap();
        }

        // 4. Grant one single-use override for `.env` only.
        fs.grant_single_use_secret_read(&[".env".to_string()])
            .unwrap();

        // Sibling Layer 2 files remain redacted.
        fs.walk(Fid::ROOT, Fid::new(30), &[".env.local".to_string()])
            .await
            .unwrap();
        assert_eq!(
            fs.open(Fid::new(30), OpenMode::Read).await,
            Err(ErrorCode::SecretRedacted)
        );
        fs.clunk(Fid::new(30)).await.unwrap();

        // First open of `.env` consumes the single-use permit and permits bounded chunked read.
        fs.walk(Fid::ROOT, Fid::new(31), &[".env".to_string()])
            .await
            .unwrap();
        fs.open(Fid::new(31), OpenMode::Read).await.unwrap();

        // Concurrent second open fails immediately because permit was atomically consumed on open.
        fs.walk(Fid::ROOT, Fid::new(32), &[".env".to_string()])
            .await
            .unwrap();
        assert_eq!(
            fs.open(Fid::new(32), OpenMode::Read).await,
            Err(ErrorCode::SecretRedacted)
        );
        fs.clunk(Fid::new(32)).await.unwrap();

        // Chunked reads on the already-opened fid finish cleanly.
        let part1 = fs.read(Fid::new(31), 0, 7).await.unwrap();
        let part2 = fs.read(Fid::new(31), 7, 64).await.unwrap();
        assert_eq!([part1, part2].concat(), b"SECRET_TOKEN=alpha\n");
        fs.clunk(Fid::new(31)).await.unwrap();

        // Subsequent open after clunk fails again (non-persistent).
        fs.walk(Fid::ROOT, Fid::new(33), &[".env".to_string()])
            .await
            .unwrap();
        assert_eq!(
            fs.open(Fid::new(33), OpenMode::Read).await,
            Err(ErrorCode::SecretRedacted)
        );
        fs.clunk(Fid::new(33)).await.unwrap();

        // A duplicate open() on an already-open fid must fail BadRequest without burning a fresh permit.
        fs.walk(Fid::ROOT, Fid::new(34), &[".env".to_string()])
            .await
            .unwrap();
        fs.grant_single_use_secret_read(&[".env".to_string()])
            .unwrap();
        fs.open(Fid::new(34), OpenMode::Read).await.unwrap();
        fs.grant_single_use_secret_read(&[".env".to_string()])
            .unwrap();
        assert_eq!(
            fs.open(Fid::new(34), OpenMode::Read).await,
            Err(ErrorCode::BadRequest)
        );
        fs.clunk(Fid::new(34)).await.unwrap();
        // The freshly granted permit is still intact for a new fid.
        fs.walk(Fid::ROOT, Fid::new(35), &[".env".to_string()])
            .await
            .unwrap();
        fs.open(Fid::new(35), OpenMode::Read).await.unwrap();
        assert_eq!(
            fs.read(Fid::new(35), 0, 64).await.unwrap(),
            b"SECRET_TOKEN=alpha\n"
        );
        fs.clunk(Fid::new(35)).await.unwrap();
    }

    #[tokio::test]
    async fn layer1_and_symlinks_cannot_be_overridden_and_file_replacement_invalidates_permit() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::create_dir_all(root.join(".ssh")).unwrap();
        std::fs::write(root.join(".ssh/id_ed25519.key"), "SSH_KEY").unwrap();
        std::fs::create_dir_all(root.join(".cargo")).unwrap();
        std::fs::write(root.join(".cargo/credentials.toml"), "CARGO_TOKEN").unwrap();
        std::fs::write(root.join(".cargo/credentials.bak"), "CARGO_BAK").unwrap();
        std::fs::write(root.join(".cargo/config.toml"), "CARGO_CFG").unwrap();
        std::fs::write(root.join(".env"), "ORIGINAL=1\n").unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("outside.env"), "OUTSIDE=1\n").unwrap();
        std::os::unix::fs::symlink(outside.path().join("outside.env"), root.join(".env.link"))
            .unwrap();

        let denylist = vec![root.join(".ssh"), root.join(".cargo/credentials")];
        let policy = HostDirPolicy::for_host_mount(root, &denylist, &[]);
        let fs = HostDirFs::new(root, HostDirAccess::ReadOnly)
            .unwrap()
            .with_policy(policy);

        // Layer 1 files cannot receive a Layer 2 override even if filename matches `*.key`.
        assert_eq!(
            fs.grant_single_use_secret_read(&[".ssh".into(), "id_ed25519.key".into()]),
            Err(ErrorCode::NoAccess)
        );
        // `.cargo/credentials*` wildcard under Layer 1 hides and denies `.bak` as well as `.toml`.
        fs.walk(Fid::ROOT, Fid::new(1), &[".cargo".into()])
            .await
            .unwrap();
        fs.open(Fid::new(1), OpenMode::Read).await.unwrap();
        let cargo_listing =
            String::from_utf8(fs.read(Fid::new(1), 0, 1024).await.unwrap()).unwrap();
        assert_eq!(cargo_listing, "config.toml");
        fs.clunk(Fid::new(1)).await.unwrap();
        assert_eq!(
            fs.walk(
                Fid::ROOT,
                Fid::new(2),
                &[".cargo".into(), "credentials.bak".into()]
            )
            .await,
            Err(ErrorCode::NoAccess)
        );

        // Symlink named like a Layer 2 secret cannot receive a single-use override.
        assert_eq!(
            fs.grant_single_use_secret_read(&[".env.link".into()]),
            Err(ErrorCode::NoAccess)
        );

        // Replacing the file between approval and open invalidates the permit (even under
        // Linux filesystems that immediately reuse unlinked inodes).
        fs.grant_single_use_secret_read(&[".env".into()]).unwrap();
        let replacement = root.join(".env.replacement");
        std::fs::write(&replacement, "SWAPPED_SECRET_CONTENT=2\n").unwrap();
        std::fs::rename(&replacement, root.join(".env")).unwrap();
        fs.walk(Fid::ROOT, Fid::new(3), &[".env".into()])
            .await
            .unwrap();
        assert_eq!(
            fs.open(Fid::new(3), OpenMode::Read).await,
            Err(ErrorCode::SecretRedacted)
        );
        fs.clunk(Fid::new(3)).await.unwrap();

        // Revoking clears unused single-use permits too.
        fs.grant_single_use_secret_read(&[".env".into()]).unwrap();
        fs.revoke();
        assert_eq!(
            fs.walk(Fid::ROOT, Fid::new(4), &[".env".into()]).await,
            Err(ErrorCode::NoAccess)
        );
    }
}

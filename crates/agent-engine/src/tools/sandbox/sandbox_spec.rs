use std::path::{Path, PathBuf};

use super::super::reified_namespace::ReifiedMountAccess;

/// Default network posture for commands run inside a sandbox.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum NetworkPosture {
    #[default]
    Deny,
    Allow,
}

impl NetworkPosture {
    pub(crate) const fn allows_network(self) -> bool {
        matches!(self, Self::Allow)
    }
}

/// Projected OS-sandbox confinement input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxSpec {
    pub host_mounts: Vec<SandboxHostMount>,
    pub readable_roots: Vec<PathBuf>,
    pub writable_roots: Vec<PathBuf>,
    pub read_denylist: Vec<PathBuf>,
    pub network: NetworkPosture,
}

/// Native mount input consumed only while a Host adapter constructs a
/// [`Sandbox`](crate::tools::Sandbox).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxHostMount {
    pub namespace_path: PathBuf,
    pub host_path: PathBuf,
    pub access: ReifiedMountAccess,
}

impl SandboxSpec {
    /// Build a single writable mount spec for isolated tests and adapters.
    pub fn seed(root: PathBuf) -> Self {
        let readable_roots = vec![root.clone()];
        let writable_roots = vec![root.clone()];
        let read_denylist = super::super::sandbox_backend::read_denylist_excluding_writable_roots(
            &Self::default_sensitive_read_denylist(),
            &writable_roots,
        );
        Self {
            host_mounts: vec![SandboxHostMount {
                namespace_path: PathBuf::from("/mnt/source"),
                host_path: root,
                access: ReifiedMountAccess::ReadWrite,
            }],
            readable_roots,
            writable_roots,
            read_denylist,
            network: NetworkPosture::Deny,
        }
    }

    /// Derive native write authority from the same Host Mount grants used by the namespace.
    pub fn from_host_mounts(grants: &[SandboxHostMount]) -> Self {
        let host_mounts = grants
            .iter()
            .map(|grant| SandboxHostMount {
                namespace_path: grant.namespace_path.clone(),
                host_path: dunce::canonicalize(&grant.host_path)
                    .unwrap_or_else(|_| dunce::simplified(&grant.host_path).to_path_buf()),
                access: grant.access,
            })
            .collect::<Vec<_>>();
        let readable_roots = host_mounts
            .iter()
            .map(|grant| grant.host_path.clone())
            .collect::<Vec<_>>();
        let writable_roots = grants
            .iter()
            .filter(|grant| grant.access == ReifiedMountAccess::ReadWrite)
            .map(|grant| {
                dunce::canonicalize(&grant.host_path)
                    .unwrap_or_else(|_| dunce::simplified(&grant.host_path).to_path_buf())
            })
            .collect::<Vec<_>>();
        let read_denylist = super::super::sandbox_backend::read_denylist_excluding_writable_roots(
            &Self::default_sensitive_read_denylist(),
            &readable_roots,
        );
        Self {
            host_mounts,
            readable_roots,
            writable_roots,
            read_denylist,
            network: NetworkPosture::Deny,
        }
    }

    /// Build the default Layer 1 sensitive-read denylist from the current user's
    /// home directory and platform data directory (Alan `Host Store` and
    /// `System Store`). If neither can be detected, keep the list empty rather
    /// than guessing.
    pub fn default_sensitive_read_denylist() -> Vec<PathBuf> {
        let mut paths = dirs::home_dir()
            .map(|home| Self::sensitive_read_denylist_for_home(&home))
            .unwrap_or_default();
        if let Some(data_dir) = dirs::data_dir() {
            for store in ["Host Store", "System Store"] {
                let candidate = data_dir.join("Alan").join(store);
                if !paths.iter().any(|existing| candidate.starts_with(existing)) {
                    paths.push(candidate);
                }
            }
        }
        paths
    }

    /// Compute the sensitive-read denylist for a single explicit Host Mount,
    /// removing entries that exactly match the granted mount root itself.
    pub fn read_denylist_for_mount(host_path: &Path) -> Vec<PathBuf> {
        let canonical = dunce::canonicalize(host_path)
            .unwrap_or_else(|_| dunce::simplified(host_path).to_path_buf());
        super::super::sandbox_backend::read_denylist_excluding_writable_roots(
            &Self::default_sensitive_read_denylist(),
            &[canonical],
        )
    }

    /// Derive Layer 1 structural exclusion paths from an explicit home directory.
    ///
    /// Excludes the full `~/Library` subtree (covering Keychains, browser vaults,
    /// Mail, Messages, Group Containers, and macOS Alan stores), CLI credential
    /// trees (`.ssh`, `.aws`, `.azure`, `.gnupg`, `.kube`, `.config/gh`,
    /// `.config/gcloud`, `.docker`, `.cargo/credentials`, `.cargo/credentials.toml`,
    /// `.npmrc`, `.netrc`, `.pypirc`), legacy dot-store directories (`.alan`,
    /// `.alan-dev`), and default XDG Alan `Host Store` / `System Store`.
    pub fn sensitive_read_denylist_for_home(home_dir: &Path) -> Vec<PathBuf> {
        [
            ".alan",
            ".alan-dev",
            ".ssh",
            ".aws",
            ".azure",
            ".cargo/credentials",
            ".cargo/credentials.toml",
            ".config/gcloud",
            ".config/gh",
            ".docker",
            ".gnupg",
            ".kube",
            ".local/share/Alan/Host Store",
            ".local/share/Alan/System Store",
            ".netrc",
            ".npmrc",
            ".pypirc",
            "Library",
        ]
        .into_iter()
        .map(|relative| home_dir.join(relative))
        .collect()
    }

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

    pub(super) fn exclude_explicit_mounts_from_read_denylist(mut self) -> Self {
        self.read_denylist = super::super::sandbox_backend::read_denylist_excluding_writable_roots(
            &self.read_denylist,
            &self.readable_roots,
        );
        self
    }
}

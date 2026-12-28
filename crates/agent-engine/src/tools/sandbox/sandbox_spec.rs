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

const HOME_SENSITIVE_SUBPATHS: &[&str] = &[
    ".alan",
    ".alan-dev",
    ".ssh",
    ".aws",
    ".azure",
    ".cargo/credentials",
    ".cargo/credentials.toml",
    ".docker",
    ".gnupg",
    ".kube",
    ".mozilla",
    ".netrc",
    ".npmrc",
    ".password-store",
    ".pki",
    ".pypirc",
    ".thunderbird",
    ".var/app",
    "Library",
    "snap",
];

const XDG_CONFIG_SENSITIVE_SUBPATHS: &[&str] = &[
    "1Password",
    "Bitwarden",
    "BraveSoftware",
    "KeePassXC",
    "Signal",
    "Slack",
    "Telegram Desktop",
    "age",
    "chromium",
    "containers/auth.json",
    "discord",
    "gcloud",
    "gh",
    "google-chrome",
    "google-chrome-beta",
    "google-chrome-canary",
    "google-chrome-for-testing",
    "google-chrome-unstable",
    "keepassxc",
    "microsoft-edge",
    "opera",
    "pip",
    "rclone",
    "sops",
    "stripe",
    "vercel",
    "vivaldi",
    "wrangler",
    "zen",
];

const XDG_DATA_SENSITIVE_SUBPATHS: &[&str] = &[
    "Alan/Host Store",
    "Alan/System Store",
    "Alan/run",
    "TelegramDesktop",
    "evolution",
    "geary",
    "gnupg",
    "keyrings",
    "kwalletd",
    "op",
    "pki",
];

const XDG_CACHE_SENSITIVE_SUBPATHS: &[&str] = &[
    "chromium",
    "google-chrome",
    "google-chrome-beta",
    "google-chrome-unstable",
];

const XDG_RUNTIME_SENSITIVE_SUBPATHS: &[&str] = &["alan"];

fn abs_env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

fn push_unique_denylist_path(paths: &mut Vec<PathBuf>, candidate: PathBuf) {
    if !paths.iter().any(|existing| candidate.starts_with(existing)) {
        paths.push(candidate);
    }
}

fn append_subpaths(paths: &mut Vec<PathBuf>, base: &Path, subpaths: &[&str]) {
    for relative in subpaths {
        push_unique_denylist_path(paths, base.join(relative));
    }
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
    /// home directory, platform data directory (Alan `Host Store`, `System Store`,
    /// and `run`), and any absolute `XDG_*` base directory overrides. If none
    /// can be detected, keep the list empty rather than guessing.
    pub fn default_sensitive_read_denylist() -> Vec<PathBuf> {
        let home = dirs::home_dir();
        let data_dir = dirs::data_dir();
        let xdg_config = abs_env_dir("XDG_CONFIG_HOME");
        let xdg_data = abs_env_dir("XDG_DATA_HOME");
        let xdg_cache = abs_env_dir("XDG_CACHE_HOME");
        let xdg_runtime = abs_env_dir("XDG_RUNTIME_DIR");
        Self::sensitive_read_denylist_with_env(
            home.as_deref(),
            data_dir.as_deref(),
            xdg_config.as_deref(),
            xdg_data.as_deref(),
            xdg_cache.as_deref(),
            xdg_runtime.as_deref(),
        )
    }

    pub(super) fn sensitive_read_denylist_with_env(
        home_dir: Option<&Path>,
        data_dir: Option<&Path>,
        xdg_config_home: Option<&Path>,
        xdg_data_home: Option<&Path>,
        xdg_cache_home: Option<&Path>,
        xdg_runtime_dir: Option<&Path>,
    ) -> Vec<PathBuf> {
        let mut paths = home_dir
            .map(Self::sensitive_read_denylist_for_home)
            .unwrap_or_default();
        if let Some(data_dir) = data_dir {
            for store in ["Host Store", "System Store", "run"] {
                push_unique_denylist_path(&mut paths, data_dir.join("Alan").join(store));
            }
        }
        if let Some(config) = xdg_config_home.filter(|path| path.is_absolute()) {
            append_subpaths(&mut paths, config, XDG_CONFIG_SENSITIVE_SUBPATHS);
        }
        if let Some(data) = xdg_data_home.filter(|path| path.is_absolute()) {
            append_subpaths(&mut paths, data, XDG_DATA_SENSITIVE_SUBPATHS);
        }
        if let Some(cache) = xdg_cache_home.filter(|path| path.is_absolute()) {
            append_subpaths(&mut paths, cache, XDG_CACHE_SENSITIVE_SUBPATHS);
        }
        if let Some(runtime) = xdg_runtime_dir.filter(|path| path.is_absolute()) {
            append_subpaths(&mut paths, runtime, XDG_RUNTIME_SENSITIVE_SUBPATHS);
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
    /// Covers macOS `~/Library`, shared CLI/cloud credential trees (`.ssh`,
    /// `.aws`, `.azure`, `.gnupg`, `.kube`, `.docker`, `.cargo/credentials`,
    /// `.cargo/credentials.toml`, `.npmrc`, `.netrc`, `.pypirc`, `.config/gh`,
    /// `.config/gcloud`), legacy dot-store directories (`.alan`, `.alan-dev`),
    /// Linux desktop keyrings/password managers, browser profiles and caches,
    /// mail/messaging stores, Flatpak/Snap user data (`.var/app`, `snap`),
    /// container/CLI auth files, and default XDG Alan `Host Store`,
    /// `System Store`, and `run`.
    pub fn sensitive_read_denylist_for_home(home_dir: &Path) -> Vec<PathBuf> {
        let mut paths = Vec::with_capacity(
            HOME_SENSITIVE_SUBPATHS.len()
                + XDG_CONFIG_SENSITIVE_SUBPATHS.len()
                + XDG_DATA_SENSITIVE_SUBPATHS.len()
                + XDG_CACHE_SENSITIVE_SUBPATHS.len(),
        );
        append_subpaths(&mut paths, home_dir, HOME_SENSITIVE_SUBPATHS);
        append_subpaths(
            &mut paths,
            &home_dir.join(".config"),
            XDG_CONFIG_SENSITIVE_SUBPATHS,
        );
        append_subpaths(
            &mut paths,
            &home_dir.join(".local/share"),
            XDG_DATA_SENSITIVE_SUBPATHS,
        );
        append_subpaths(
            &mut paths,
            &home_dir.join(".cache"),
            XDG_CACHE_SENSITIVE_SUBPATHS,
        );
        paths
    }

    /// Return `true` when `name` matches a Layer 2 secret filename pattern:
    /// `.env`, `.env.*` (excluding `.env.example`, `.env.sample`, `.env.template`),
    /// `*.pem`, `*.key`, `*.p12`, or `*credentials*.json`.
    pub fn is_layer2_secret_filename(name: &str) -> bool {
        super::secret_rules::is_layer2_secret_filename(name)
    }

    pub(super) fn exclude_explicit_mounts_from_read_denylist(mut self) -> Self {
        self.read_denylist = super::super::sandbox_backend::read_denylist_excluding_writable_roots(
            &self.read_denylist,
            &self.readable_roots,
        );
        self
    }
}

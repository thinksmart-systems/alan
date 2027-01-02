//! Startup executable freshness detection for `alan mcp-serve`.
//!
//! Long-lived stdio MCP servers spawned from `/Applications/Alan.app/Contents/Resources/bin/alan`
//! can outlive an atomic app-bundle swap (which renames the prior bundle to
//! `.Alan.app.backup.<id>` and unlinks it). Tracking the startup executable identity lets
//! `mcp-serve` self-exit cleanly when idle and refuse to boot an obsolete embedded Host.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Default interval for periodic idle executable-freshness checks in `alan mcp-serve`.
pub(crate) const DEFAULT_STALE_IDLE_CHECK_INTERVAL: Duration = Duration::from_secs(60);

const BACKUP_BUNDLE_MARKER: &str = ".Alan.app.backup.";

/// Result of checking whether the running `alan` executable is still the live on-disk binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FreshnessStatus {
    Fresh,
    Stale { reason: String },
}

/// On-disk identity captured when `alan mcp-serve` starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StartupExecutableIdentity {
    path: PathBuf,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(not(unix))]
    len: u64,
    #[cfg(not(unix))]
    modified: Option<std::time::SystemTime>,
}

impl StartupExecutableIdentity {
    /// Capture on-disk metadata identity for `path` (canonicalizing symlinks when possible).
    pub(crate) fn from_path(path: PathBuf) -> std::io::Result<Self> {
        let canonical = std::fs::canonicalize(&path).unwrap_or(path);
        let meta = std::fs::metadata(&canonical)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Ok(Self {
                path: canonical,
                dev: meta.dev(),
                ino: meta.ino(),
            })
        }
        #[cfg(not(unix))]
        {
            Ok(Self {
                path: canonical,
                len: meta.len(),
                modified: meta.modified().ok(),
            })
        }
    }

    /// Check whether this startup executable identity still matches the live file on disk.
    pub(crate) fn check(&self) -> FreshnessStatus {
        if path_is_backup_bundle(&self.path) {
            return FreshnessStatus::Stale {
                reason: format!(
                    "executable path `{}` points to a backup bundle",
                    self.path.display()
                ),
            };
        }
        let meta = match std::fs::metadata(&self.path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == ErrorKind::NotFound => {
                return FreshnessStatus::Stale {
                    reason: format!("executable `{}` was removed from disk", self.path.display()),
                };
            }
            Err(err) => {
                tracing::debug!(
                    %err,
                    path = %self.path.display(),
                    "executable freshness metadata check failed"
                );
                return FreshnessStatus::Fresh;
            }
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.dev() != self.dev || meta.ino() != self.ino {
                return FreshnessStatus::Stale {
                    reason: format!(
                        "executable `{}` was replaced on disk (inode changed from {}:{} to {}:{})",
                        self.path.display(),
                        self.dev,
                        self.ino,
                        meta.dev(),
                        meta.ino()
                    ),
                };
            }
        }
        #[cfg(not(unix))]
        {
            let modified = meta.modified().ok();
            if meta.len() != self.len || modified != self.modified {
                return FreshnessStatus::Stale {
                    reason: format!("executable `{}` was replaced on disk", self.path.display()),
                };
            }
        }
        FreshnessStatus::Fresh
    }
}

/// Injectable executable freshness checker owned by [`super::McpRegistry`].
#[derive(Clone)]
pub(crate) struct BinaryFreshness {
    probe: Arc<dyn Fn() -> FreshnessStatus + Send + Sync>,
}

impl std::fmt::Debug for BinaryFreshness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BinaryFreshness").finish_non_exhaustive()
    }
}

impl Default for BinaryFreshness {
    fn default() -> Self {
        Self::from_current_exe()
    }
}

impl BinaryFreshness {
    /// Capture freshness tracking from the running process's `current_exe()`.
    pub(crate) fn from_current_exe() -> Self {
        let raw_exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(err) => {
                tracing::warn!(
                    %err,
                    "failed to resolve current executable for mcp-serve freshness tracking"
                );
                return Self::always_fresh();
            }
        };
        if path_is_backup_bundle(&raw_exe) {
            return Self::always_stale(format!(
                "current executable `{}` points to a backup bundle",
                raw_exe.display()
            ));
        }
        let startup_path = std::fs::canonicalize(&raw_exe).unwrap_or(raw_exe);
        if path_is_backup_bundle(&startup_path) {
            return Self::always_stale(format!(
                "current executable `{}` points to a backup bundle",
                startup_path.display()
            ));
        }
        match StartupExecutableIdentity::from_path(startup_path.clone()) {
            Ok(identity) => Self {
                probe: Arc::new(move || {
                    if let Ok(live_exe) = std::env::current_exe()
                        && path_is_backup_bundle(&live_exe)
                    {
                        return FreshnessStatus::Stale {
                            reason: format!(
                                "current executable `{}` points to a backup bundle",
                                live_exe.display()
                            ),
                        };
                    }
                    identity.check()
                }),
            },
            Err(err) if err.kind() == ErrorKind::NotFound => Self::always_stale(format!(
                "startup executable `{}` is no longer present on disk",
                startup_path.display()
            )),
            Err(err) => {
                tracing::warn!(
                    %err,
                    path = %startup_path.display(),
                    "failed to stat startup executable for mcp-serve freshness tracking"
                );
                Self::always_fresh()
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn for_path(path: PathBuf) -> std::io::Result<Self> {
        let identity = StartupExecutableIdentity::from_path(path)?;
        Ok(Self {
            probe: Arc::new(move || identity.check()),
        })
    }

    #[cfg(test)]
    pub(crate) fn from_probe(probe: impl Fn() -> FreshnessStatus + Send + Sync + 'static) -> Self {
        Self {
            probe: Arc::new(probe),
        }
    }

    fn always_fresh() -> Self {
        Self {
            probe: Arc::new(|| FreshnessStatus::Fresh),
        }
    }

    fn always_stale(reason: String) -> Self {
        Self {
            probe: Arc::new(move || FreshnessStatus::Stale {
                reason: reason.clone(),
            }),
        }
    }

    /// Evaluate whether the running executable is still fresh on disk.
    pub(crate) fn check(&self) -> FreshnessStatus {
        (self.probe)()
    }
}

fn path_is_backup_bundle(path: &Path) -> bool {
    path.to_string_lossy().contains(BACKUP_BUNDLE_MARKER)
}

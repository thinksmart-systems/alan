//! Priority-ordered discovery of the `alan` CLI executable.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

/// Where [`discover_alan_binary`] found the selected `alan` binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlanBinarySource {
    /// Caller-provided explicit executable path.
    ExplicitOverride,
    /// `ALAN_BIN` environment variable.
    EnvOverride,
    /// User-local installation at `~/.local/bin/alan`.
    UserLocalBin,
    /// System `PATH` lookup.
    PathLookup,
    /// App-bundled fallback (e.g., `Contents/Resources/bin/alan`).
    BundledResource,
}

/// Resolved `alan` executable path and its discovery source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlanBinary {
    pub path: PathBuf,
    pub source: AlanBinarySource,
}

/// Discover the `alan` binary in ADR-0069 priority order:
///
/// 1. `explicit` override (if supplied)
/// 2. `ALAN_BIN` environment variable (if non-empty)
/// 3. `~/.local/bin/alan` (system user-local install)
/// 4. `alan` on `PATH`
/// 5. `bundled` fallback (e.g. `Contents/Resources/bin/alan`)
pub fn discover_alan_binary(explicit: Option<&Path>, bundled: Option<&Path>) -> Result<AlanBinary> {
    let env_override = std::env::var_os("ALAN_BIN")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let home = dirs::home_dir();
    let path_env = std::env::var_os("PATH");
    discover_alan_binary_with_env(
        explicit,
        env_override.as_deref(),
        home.as_deref(),
        path_env.as_deref(),
        bundled,
    )
}

pub(crate) fn discover_alan_binary_with_env(
    explicit: Option<&Path>,
    env_override: Option<&Path>,
    home_dir: Option<&Path>,
    path_env: Option<&std::ffi::OsStr>,
    bundled: Option<&Path>,
) -> Result<AlanBinary> {
    if let Some(path) = explicit {
        if is_executable_file(path) {
            return Ok(AlanBinary {
                path: path.to_path_buf(),
                source: AlanBinarySource::ExplicitOverride,
            });
        }
        bail!(
            "explicit alan binary is not an executable file: {}",
            path.display()
        );
    }

    if let Some(path) = env_override {
        if is_executable_file(path) {
            return Ok(AlanBinary {
                path: path.to_path_buf(),
                source: AlanBinarySource::EnvOverride,
            });
        }
        bail!(
            "ALAN_BIN does not point to an executable file: {}",
            path.display()
        );
    }

    if let Some(home) = home_dir {
        let candidate = home.join(".local").join("bin").join("alan");
        if is_executable_file(&candidate) {
            return Ok(AlanBinary {
                path: candidate,
                source: AlanBinarySource::UserLocalBin,
            });
        }
    }

    if let Some(paths) = path_env {
        for dir in std::env::split_paths(paths) {
            let candidate = dir.join("alan");
            if is_executable_file(&candidate) {
                return Ok(AlanBinary {
                    path: candidate,
                    source: AlanBinarySource::PathLookup,
                });
            }
        }
    }

    if let Some(path) = bundled
        && is_executable_file(path)
    {
        return Ok(AlanBinary {
            path: path.to_path_buf(),
            source: AlanBinarySource::BundledResource,
        });
    }

    bail!(
        "could not locate an `alan` executable (checked explicit override, ALAN_BIN, ~/.local/bin/alan, PATH, and bundled fallback)"
    )
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    meta.is_file() && (meta.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_exec(path: &Path) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, b"#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn discovery_respects_priority_order_and_bundled_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let explicit = tmp.path().join("explicit/alan");
        let env_bin = tmp.path().join("env/alan");
        let home = tmp.path().join("home");
        let user_local = home.join(".local/bin/alan");
        let path_dir = tmp.path().join("sysbin");
        let path_bin = path_dir.join("alan");
        let bundled = tmp.path().join("App.app/Contents/Resources/bin/alan");

        make_exec(&bundled);
        let found =
            discover_alan_binary_with_env(None, None, Some(&home), None, Some(&bundled)).unwrap();
        assert_eq!(found.source, AlanBinarySource::BundledResource);
        assert_eq!(found.path, bundled);

        make_exec(&path_bin);
        let found = discover_alan_binary_with_env(
            None,
            None,
            Some(&home),
            Some(path_dir.as_os_str()),
            Some(&bundled),
        )
        .unwrap();
        assert_eq!(found.source, AlanBinarySource::PathLookup);
        assert_eq!(found.path, path_bin);

        make_exec(&user_local);
        let found = discover_alan_binary_with_env(
            None,
            None,
            Some(&home),
            Some(path_dir.as_os_str()),
            Some(&bundled),
        )
        .unwrap();
        assert_eq!(found.source, AlanBinarySource::UserLocalBin);
        assert_eq!(found.path, user_local);

        make_exec(&env_bin);
        let found = discover_alan_binary_with_env(
            None,
            Some(&env_bin),
            Some(&home),
            Some(path_dir.as_os_str()),
            Some(&bundled),
        )
        .unwrap();
        assert_eq!(found.source, AlanBinarySource::EnvOverride);
        assert_eq!(found.path, env_bin);

        make_exec(&explicit);
        let found = discover_alan_binary_with_env(
            Some(&explicit),
            Some(&env_bin),
            Some(&home),
            Some(path_dir.as_os_str()),
            Some(&bundled),
        )
        .unwrap();
        assert_eq!(found.source, AlanBinarySource::ExplicitOverride);
        assert_eq!(found.path, explicit);
    }
}

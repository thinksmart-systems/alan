//! External `aP` Unix-socket mount parsing and peer-verified connection for
//! `alan host serve --mount <NS_PATH>=<UNIX_SOCK>[:ro|:rw]`.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use alan_ap::{FileServer, ImportedFileServer};
use alan_kernel::Access;
use anyhow::{Context, Result, bail, ensure};
use tokio::io::BufReader;
use tokio::net::UnixStream;

const RESERVED_MNT_NAMES: &[&str] = &[
    "branch",
    "catalog",
    "connections",
    "host-mount",
    "llm",
    "mem",
    "package",
    "route",
    "service-manager",
];

/// Validated `--mount` specification for `alan host serve`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedExternalMount {
    pub namespace_path: String,
    pub socket_path: PathBuf,
    pub access: Access,
}

/// Parse `<NS_PATH>=<UNIX_SOCK>[:ro|:rw]`, rejecting reserved `/mnt/*` paths and
/// relative socket paths fail-closed.
pub(crate) fn parse_external_mount(raw: &str) -> Result<ParsedExternalMount> {
    let Some((ns_raw, rhs)) = raw.split_once('=') else {
        bail!("invalid `--mount` value `{raw}`; expected `<NS_PATH>=<UNIX_SOCK>[:ro|:rw]`");
    };
    let namespace_path = validate_mount_namespace_path(ns_raw)?;
    let (sock_raw, access) = if let Some(prefix) = rhs.strip_suffix(":ro") {
        (prefix, Access::ReadOnly)
    } else if let Some(prefix) = rhs.strip_suffix(":rw") {
        (prefix, Access::ReadWrite)
    } else {
        (rhs, Access::ReadOnly)
    };
    ensure!(
        !sock_raw.is_empty(),
        "empty socket path in `--mount` value `{raw}`"
    );
    let socket_path = PathBuf::from(sock_raw);
    ensure!(
        socket_path.is_absolute(),
        "`--mount` socket path must be absolute: `{}`",
        socket_path.display()
    );
    ensure!(
        !socket_path
            .components()
            .any(|c| matches!(c, Component::CurDir | Component::ParentDir)),
        "`--mount` socket path must not contain relative components: `{}`",
        socket_path.display()
    );
    Ok(ParsedExternalMount {
        namespace_path,
        socket_path,
        access,
    })
}

fn validate_mount_namespace_path(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    ensure!(
        trimmed.starts_with("/mnt/"),
        "`--mount` namespace path must live under `/mnt/<name>`: `{trimmed}`"
    );
    let rest = trimmed.trim_start_matches("/mnt/");
    ensure!(
        !rest.is_empty() && !rest.ends_with('/'),
        "`--mount` namespace path must target a non-empty `/mnt/<name>` path: `{trimmed}`"
    );
    let segments: Vec<&str> = rest.split('/').collect();
    for segment in &segments {
        ensure!(
            !segment.is_empty() && *segment != "." && *segment != "..",
            "`--mount` namespace path contains invalid segment `{segment}`: `{trimmed}`"
        );
    }
    let top = segments[0];
    ensure!(
        !RESERVED_MNT_NAMES.contains(&top),
        "`--mount` path `{trimmed}` targets reserved Alan OS mount `/mnt/{top}`"
    );
    Ok(format!("/mnt/{}", segments.join("/")))
}

/// Connect to an app-exported raw `aP` Unix socket, verifying `peer_uid == current_uid`,
/// and return an [`ImportedFileServer`] ready for namespace mounting.
pub(crate) async fn connect_external_mount(
    spec: &ParsedExternalMount,
) -> Result<(String, Arc<dyn FileServer>, Access)> {
    let stream = UnixStream::connect(&spec.socket_path)
        .await
        .with_context(|| {
            format!(
                "connect to external `--mount` socket `{}` for `{}`",
                spec.socket_path.display(),
                spec.namespace_path
            )
        })?;
    verify_same_uid(&stream, &spec.socket_path)?;
    let (read, write) = stream.into_split();
    let imported: Arc<dyn FileServer> =
        Arc::new(ImportedFileServer::new(BufReader::new(read), write));
    Ok((spec.namespace_path.clone(), imported, spec.access))
}

#[allow(
    unsafe_code,
    reason = "POSIX geteuid for same-UID Unix socket peer check"
)]
fn verify_same_uid(stream: &UnixStream, socket_path: &Path) -> Result<()> {
    let cred = stream
        .peer_cred()
        .with_context(|| format!("read peer credentials for `{}`", socket_path.display()))?;
    // SAFETY: `geteuid` is a thread-safe POSIX syscall taking no pointers.
    let expected = unsafe { libc::geteuid() };
    ensure!(
        cred.uid() == expected,
        "external `--mount` socket `{}` peer UID {} does not match current UID {}",
        socket_path.display(),
        cred.uid(),
        expected
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_external_mount_accepts_valid_specs_and_defaults_to_ro() {
        let ro = parse_external_mount("/mnt/cadio=/tmp/cadio.ap.sock").unwrap();
        assert_eq!(ro.namespace_path, "/mnt/cadio");
        assert_eq!(ro.socket_path, PathBuf::from("/tmp/cadio.ap.sock"));
        assert_eq!(ro.access, Access::ReadOnly);

        let rw = parse_external_mount("/mnt/m3=/tmp/m3.ap.sock:rw").unwrap();
        assert_eq!(rw.namespace_path, "/mnt/m3");
        assert_eq!(rw.socket_path, PathBuf::from("/tmp/m3.ap.sock"));
        assert_eq!(rw.access, Access::ReadWrite);
    }

    #[test]
    fn parse_external_mount_rejects_reserved_and_malformed_paths() {
        for bad in [
            "/mnt=/tmp/a.sock",
            "/mnt/mem=/tmp/a.sock:rw",
            "/mnt/connections=/tmp/a.sock:ro",
            "/mnt/host-mount=/tmp/a.sock:ro",
            "/mnt/branch=/tmp/a.sock:rw",
            "/etc/foo=/tmp/a.sock:ro",
            "/mnt/app/../mem=/tmp/a.sock:ro",
            "/mnt/app=relative.sock:ro",
            "no-equals-sign",
        ] {
            assert!(
                parse_external_mount(bad).is_err(),
                "expected `{bad}` to be rejected"
            );
        }
    }
}

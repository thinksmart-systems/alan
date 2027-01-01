//! Explicit hardware contract. Supply the static Linux binary as argv[0] of the VM.
#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

use alan_ap::{InProcessTransport, export_file_server};
use alan_hostfs::{HostDirAccess, HostDirFs};
use alan_kernel::{Access, MountFs, Namespace};
use std::{fs, os::unix::fs::PermissionsExt, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    net::UnixStream,
    process::Command,
    time::sleep,
};

#[tokio::test]
#[ignore = "requires Apple container, cached image and a Linux arm64 musl Guest helper"]
async fn guest_files_obey_the_exported_namespace() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir_in("/private/tmp")?;
    let socket = tmp.path().join("ap");
    let bin = tmp.path().join("bin");
    fs::create_dir(&bin)?;
    // Use the same bytes as the Host when qualifying a release build.
    // A standalone hardware probe can still supply a fixture explicitly.
    #[cfg(embedded_guest_mount)]
    let helper = include_bytes!(env!("ALAN_GUEST_MOUNT"));
    #[cfg(not(embedded_guest_mount))]
    let helper = fs::read(std::env::var("ALAN_TEST_GUEST_MOUNT")?)?;
    let mount = bin.join("mount");
    fs::write(&mount, helper)?;
    fs::set_permissions(&mount, fs::Permissions::from_mode(0o555))?;
    let mut ns = Namespace::new();
    let mut sources = Vec::new();
    for (mount, access) in [
        ("/mnt/ro", Access::ReadOnly),
        ("/mnt/rw", Access::ReadWrite),
        ("/agent/self", Access::ReadOnly),
    ] {
        let path = tmp.path().join(mount.trim_start_matches('/'));
        fs::create_dir_all(&path)?;
        fs::write(path.join("note"), "original")?;
        let tree = Arc::new(HostDirFs::new(path, HostDirAccess::ReadWrite)?);
        ns.mount(mount, InProcessTransport::new(tree.clone()), access);
        sources.push(tree);
    }
    let root = Arc::new(MountFs::new(ns));
    let name = format!("alan-fuse-{}", uuid::Uuid::new_v4());
    const IMAGE: &str = "docker.io/library/rust@sha256:3c38f3f82c2f3d73da3b38e18d279393a04cb43ddded0e35088a8c3324d40900";
    let mut guest = Command::new("container");
    guest
        .args([
            "run",
            "--name",
            &name,
            "--rm",
            "--progress",
            "none",
            "--network",
            "none",
            "--no-dns",
            "--cpus",
            "1",
            "--memory",
            "512M",
            "--cap-add",
            "CAP_SYS_ADMIN",
            "--mount",
        ])
        .arg(format!(
            "type=bind,source={},target=/opt/alan,readonly",
            bin.display()
        ))
        .args([
            "--publish-socket",
            &format!("{}:/run/alan/ap.sock", socket.display()),
            "--entrypoint",
            "/opt/alan/mount",
            IMAGE,
            r#"
            set -ex
            grep -q '^CapBnd:[[:space:]]*0*$' /proc/self/status
            grep -q '^NoNewPrivs:[[:space:]]*1$' /proc/self/status
            test "$(ls /mnt)" = "$(printf 'ro\nrw')"
            test "$(cat /agent/self/note)" = original
            test "$(cat /mnt/ro/note)" = original
            test ! -e /mnt/hidden
            if (echo denied >>/mnt/ro/note); then exit 11; fi
            exec 3</mnt/ro/note
            if (echo denied >/mnt/rw/note); then exit 13; fi
            if (echo denied >>/mnt/rw/note); then exit 14; fi
            if (mkdir /mnt/rw/new); then exit 15; fi
            test "$(cat /mnt/rw/note)" = original
            echo READY
            while ! test -e /mnt/rw/revoked; do sleep 0.1; done
            if cat <&3; then exit 12; fi
        "#,
        ])
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut guest = guest.spawn()?;
    let mut output = BufReader::new(guest.stdout.take().expect("guest stdout")).lines();
    let serve = async {
        loop {
            sleep(Duration::from_millis(100)).await;
            let Ok(stream) = UnixStream::connect(&socket).await else {
                continue;
            };
            let (read, write) = stream.into_split();
            let mut reader = BufReader::new(read);
            if matches!(reader.fill_buf().await,Ok(bytes) if !bytes.is_empty()) {
                return export_file_server(root.clone(), reader, write).await;
            }
        }
    };
    let revoke = async {
        loop {
            match output.next_line().await?.as_deref() {
                Some("READY") => break,
                None => return Err(std::io::Error::other("guest exited before revocation")),
                _ => {}
            }
        }
        sources[0].revoke();
        fs::write(tmp.path().join("mnt/rw/revoked"), "done")
    };
    let result = tokio::time::timeout(Duration::from_secs(90), async {
        tokio::try_join!(
            async {
                let status = guest.wait().await?;
                if !status.success() {
                    return Err(std::io::Error::other(status.to_string()));
                }
                Ok(())
            },
            async { serve.await.map_err(std::io::Error::other) },
            revoke
        )
    })
    .await;
    if !matches!(result, Ok(Ok(_))) {
        let _ = Command::new("container")
            .args(["delete", "--force", &name])
            .output()
            .await;
        anyhow::bail!("guest mount probe failed: {result:?}");
    }
    assert_eq!(fs::read(tmp.path().join("mnt/rw/note"))?, b"original");
    root.discard_all().await;
    assert_eq!(fs::read(tmp.path().join("mnt/ro/note"))?, b"original");
    Ok(())
}

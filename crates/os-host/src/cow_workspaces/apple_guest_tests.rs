//! Platform qualification with a real Apple VM and the Host's native CoW clone.
//! Run explicitly with an installed kernel and a locally cached arm64 Rust image.
use super::*;
use crate::SystemStorePaths;
use std::process::Command;

#[test]
#[ignore = "requires Apple container, a running service and the Rust guest image"]
fn apple_guest_runs_alan_ap_tests_offline_in_a_private_clone() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let source = tmp.path().join("input");
    fs::create_dir_all(source.join("src"))?;
    // Stage exactly one dependency-free Alan module. Never export a checkout or
    // the developer's package caches to a platform qualification run.
    let module = concat!(
        include_str!("../../../ap/src/version.rs"),
        r#"
        #[test]
        fn no_direct_network() {
            use std::net::{TcpStream, UdpSocket};
            let dst = "192.0.2.1:443".parse().unwrap();
            let timeout = std::time::Duration::from_secs(1);
            assert!(TcpStream::connect_timeout(&dst, timeout).is_err());
            assert!(UdpSocket::bind("0.0.0.0:0").unwrap().connect(dst).is_err());
        }
        "#
    );
    fs::write(source.join("src/lib.rs"), module)?;
    fs::write(
        source.join("Cargo.toml"),
        "[package]\nname='alan-ap-probe'\nversion='0.0.0'\nedition='2024'\n",
    )?;
    let canary = tmp.path().join("host-only");
    fs::write(&canary, "outside the grant")?;

    let store = SystemStorePaths::from_root(&tmp.path().join("System Store"))?;
    let (manager, _) = CowWorkspaceManager::new(CowWorkspaceConfig::new(store, "apple-test")?)?;
    let input = manager.pin_input(
        source.clone(),
        "probe".into(),
        Pid(1),
        CloneFallbackPolicy::RequireNativeCow,
    )?;
    let tree = input.record.tree_path.clone();
    let name = format!("alan-test-{}", uuid::Uuid::new_v4());
    let output = Command::new("container")
        .env("ALAN_HOST_ONLY", "must-stay-on-host")
        .args([
            "run",
            "--rm",
            "--name",
            &name,
            "--network",
            "none",
            "--no-dns",
        ])
        .args(["--cpus", "1", "--memory", "768M", "--volume"])
        .arg(format!("{}:/workspace", tree.display()))
        .args(["--workdir", "/workspace", "--entrypoint", "/bin/sh"])
        .args([
            "docker.io/library/rust@sha256:3c38f3f82c2f3d73da3b38e18d279393a04cb43ddded0e35088a8c3324d40900",
            "-ec",
            r#"
            test "$(uname -s)" = Linux
            test ! -e "$1"
            test -z "${ALAN_HOST_ONLY+x}"
            test "$(ls /sys/class/net)" = lo
            printf '\n// guest edit\n' >> src/lib.rs
            export CARGO_TARGET_DIR=/tmp/target
            cargo test --offline --lib
        "#,
            "probe",
        ])
        .arg(&canary)
        .output()?;
    assert!(
        output.status.success(),
        "Apple VM failed: {} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout)?;
    assert!(
        stdout.contains("bump_increments_only_that_key ... ok")
            && stdout.contains("no_direct_network ... ok"),
        "{stdout}"
    );
    assert!(fs::read_to_string(tree.join("src/lib.rs"))?.ends_with("// guest edit\n"));
    assert_eq!(fs::read_to_string(source.join("src/lib.rs"))?, module);
    assert!(!source.join("Cargo.lock").exists());
    drop(input);
    assert!(!tree.exists());
    Ok(())
}

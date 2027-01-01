//! Exercise the actual guest launch paths for each qualified Linux backend.
use super::*;
use alan_agent_engine::tools::{Tool, ToolContext};

pub(super) async fn qualify(
    isolation: &str,
    ctx: &ToolContext,
    store: &SystemStorePaths,
    source: &Path,
) {
    let Some(archive) = std::env::var_os("ALAN_TEST_GUEST_RUST") else {
        panic!("set ALAN_TEST_GUEST_RUST to the built Guest Rust archive");
    };
    if isolation == "oci" {
        let mut restricted = ctx.clone();
        restricted.isolation = Some(alan_agent_protocol::ExecutionIsolation::Microvm);
        let denied = alan_tools::BashTool
            .execute(
                json!({"command":"exit 0","isolation":"oci","inputs":[]}),
                &restricted,
            )
            .await
            .unwrap_err();
        assert!(denied.to_string().contains("accessible KVM"), "{denied}");
    }
    let check = alan_tools::BashTool
        .execute(
            json!({
                "command":r#"set -e
                    test -z "$ALAN_HOST_ONLY"
                    test ! -e .git
                    test ! -e /run/alan/ap.sock
                    test "$(wc -l < /proc/net/route)" -eq 1
                    if test -d /sys/class/net; then
                        grep -q virtiofs /proc/mounts
                    else
                        grep -q '^Seccomp:[[:space:]]*2$' /proc/self/status
                        for ns in user mnt pid net; do readlink /proc/self/ns/$ns; done
                    fi
                    for cache in "$CARGO_HOME" "$npm_config_store_dir" "$PIP_CACHE_DIR"; do
                      touch "$cache/poison"
                    done
                    uname -r
                    exit 33"#,
                "isolation":isolation, "inputs":["src/lib.rs"]
            }),
            ctx,
        )
        .await
        .unwrap();
    assert_eq!(check["exit_code"], 33, "{check}");
    let mut report = check["stdout"].as_str().unwrap().lines();
    if isolation == "oci" {
        for ns in ["user", "mnt", "pid", "net"] {
            let host = fs::read_link(format!("/proc/self/ns/{ns}")).unwrap();
            let child = report.next().unwrap();
            assert!(child.starts_with(ns));
            assert_ne!(child, host.to_str().unwrap());
        }
    }
    let release = report.next().unwrap();
    let host = fs::read_to_string("/proc/sys/kernel/osrelease").unwrap();
    assert_eq!(release == host.trim(), isolation == "oci");
    eprintln!("{isolation} guest kernel {release}");

    let project = store.guest_dependencies(source, isolation).unwrap();
    let package = project.join("alan-rust.tgz");
    let probe = || {
        alan_tools::BashTool.execute(
            json!({
                "command": r#"
            set -e
            printf '\n%s\n' '#[test] fn guest_test() {
                assert_eq!(val(), 1);
                let exe = std::env::current_exe().unwrap();
                let target = std::env::current_dir().unwrap().join("target/debug");
                assert!(exe.starts_with(target) && exe.is_file());
            }' >> src/lib.rs
            cargo test --offline --lib -- --color never --exact guest_test
            test -f Cargo.lock
            rustc --version
            cargo --version
        "#,
                "isolation": isolation,
                "inputs": ["Cargo.toml", "src/lib.rs"]
            }),
            ctx,
        )
    };
    let original = fs::read(source.join("src/lib.rs")).unwrap();
    let manifest = fs::read(source.join("Cargo.toml")).unwrap();
    let assert_unchanged = || {
        assert_eq!(fs::read(source.join("src/lib.rs")).unwrap(), original);
        assert_eq!(fs::read(source.join("Cargo.toml")).unwrap(), manifest);
        assert!(!source.join("Cargo.lock").exists());
        assert!(!source.join("target").exists());
    };
    let backend = if isolation == "oci" {
        "rootless-oci"
    } else {
        "linux-kvm"
    };

    // A minimal Guest can boot without Rust. The same offline build must
    // fail inside that Guest until the vetted archive has been provisioned.
    assert!(!package.exists());
    let missing = probe().await.unwrap();
    assert_eq!(missing["execution"]["actual"], backend, "{missing}");
    assert_eq!(missing["exit_code"], 127, "{missing}");
    assert!(
        missing["stderr"].as_str().unwrap().contains("cargo"),
        "{missing}"
    );
    assert_unchanged();

    fs::create_dir_all(&project).unwrap();
    fs::write(&package, b"incorrect artifact").unwrap();
    let error = probe().await.unwrap_err();
    assert!(
        error.to_string().contains("toolchain digest mismatch"),
        "{error}"
    );
    assert_unchanged();
    fs::copy(archive, &package).unwrap();
    let result = probe().await.unwrap();
    fs::remove_file(package).unwrap();
    assert_eq!(result["exit_code"], 0, "{result}");
    let output = result["stdout"].as_str().unwrap();
    let version = include_str!("../../../../rust-toolchain.toml")
        .split('"')
        .nth(1)
        .unwrap();
    assert!(output.contains(&format!("rustc {version}")), "{result}");
    assert!(output.contains(&format!("cargo {version}")), "{result}");
    assert!(output.contains("guest_test ... ok"), "{result}");
    assert!(
        output.contains("test result: ok. 1 passed; 0 failed; 0 ignored;"),
        "{result}"
    );
    assert_eq!(result["execution"]["actual"], backend);
    eprintln!(
        "Guest {} Rust artifact {:?}\n{output}",
        result["execution"]["actual"],
        option_env!("ALAN_GUEST_RUST_SHA256")
    );
    assert_unchanged();
}

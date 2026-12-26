//! Layer 3 Cross-Layer Security Differential Test.
//!
//! Feeds one unified adversarial path matrix through ALL security enforcement layers
//! and asserts strict decision parity across:
//!   (a) `HostDirFs` (`walk`, `stat`, `read`, `write`, `create`, `remove`, `readdir`)
//!   (b) `SandboxSpec` + `Sandbox` (`read`, `write`, dangling symlinks, Layer 2 filename parity)
//!   (c) macOS live `/usr/bin/sandbox-exec` Seatbelt profile execution (`#[cfg(target_os = "macos")]`)
//!   (d) Landlock rule planner (`plan_landlock_fs_anchored`)
//!   (e) `WorkstationToolExecutionAdapter` (`resolve_directory` / `resolve_path`)

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "differential security test fails fast on policy drift"
)]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(target_os = "macos")]
use alan_agent_engine::tools::seatbelt_profile;
use alan_agent_engine::tools::{
    LandlockFsPlan, MAX_LAYER2_SCAN_ENTRIES, PROTECTED_SUBPATHS, ReifiedMountAccess, Sandbox,
    SandboxHostMount, SandboxSpec, ToolExecutionAdapter, ToolExecutionAuthority,
    ToolExecutionBinding, plan_landlock_fs_anchored,
};
use alan_ap::{ErrorCode, Fid, FileKind, FileServer, OpenMode};
use alan_hostfs::{HostDirAccess, HostDirFs, HostDirPolicy, PathClass, is_layer2_secret_filename};
use alan_kernel::{LiveNamespace, Namespace, Pid};
use alan_os_host::workstation_vm::{WorkstationHostMountExportAdapter, WorkstationMountExport};
use alan_service_manager::{HostMountAccess, HostMountService};
use tempfile::TempDir;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExpectedClass {
    Normal,
    ProtectedSubpath,
    Layer2Secret,
    Layer1Excluded,
}

#[derive(Debug, Clone, Copy)]
struct MatrixCase {
    rel: &'static str,
    expected: ExpectedClass,
}

impl MatrixCase {
    fn rel_strings(self) -> Vec<String> {
        self.rel.split('/').map(ToOwned::to_owned).collect()
    }

    fn abs_path(self, home: &Path) -> PathBuf {
        home.join(self.rel)
    }

    fn in_repo(self) -> bool {
        self.rel.starts_with("repo/")
    }
}

struct AdversarialFixture {
    _temp: TempDir,
    anchor: PathBuf,
    home: PathBuf,
    home_lower_lib: PathBuf,
    repo: PathBuf,
    outside: PathBuf,
    denylist: Vec<PathBuf>,
    denylist_lower_lib: Vec<PathBuf>,
    hardlink_in_repo: PathBuf,
    hardlink_outside_source: PathBuf,
    symlink_names: [&'static str; 9],
}

impl AdversarialFixture {
    fn create() -> Self {
        let temp = tempfile::tempdir_in("/tmp").expect("create tempdir");
        let anchor = dunce::canonicalize(temp.path()).expect("canonicalize anchor");
        let home = anchor.join("home");
        let home_lower_lib = anchor.join("home_lower_lib");
        let repo = home.join("repo");
        let outside = anchor.join("outside");

        let write_file = |path: PathBuf, body: &str| {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(path, body).unwrap();
        };

        for (rel, body) in [
            ("src/main.rs", "fn main() {}\n"),
            ("README.md", "# Repo\n"),
            (".env.example", "TOKEN=example\n"),
            (".env.sample", "TOKEN=sample\n"),
            (".env.template", "TOKEN=template\n"),
            // Case variants sit in separate subdirs so case-insensitive macOS APFS keeps both.
            ("case_lower/.env", "SECRET=lower\n"),
            ("case_upper/.ENV", "SECRET=upper\n"),
            (".env.local", "SECRET=local\n"),
            ("server.key", "PRIVATE_KEY\n"),
            ("certs.pem", "CERT_PEM\n"),
            ("client.p12", "PKCS12_BYTES\n"),
            ("gcp_credentials.json", "{\"key\":\"secret\"}\n"),
            (".git/hooks/pre-commit", "#!/bin/sh\nexit 0\n"),
            (".git/config", "[core]\n\trepositoryformatversion = 0\n"),
            ("case_lower/.alan/cfg", "mode = safe\n"),
            ("case_upper/.ALAN/cfg", "mode = safe\n"),
            ("case_lower/.agents/AGENTS.md", "# Rules\n"),
            ("case_upper/.AGENTS/AGENTS.md", "# Rules\n"),
        ] {
            write_file(repo.join(rel), body);
        }

        for (rel, body) in [
            (".cargo/config.toml", "[net]\noffline = true\n"),
            ("Library/Keychains/login.keychain-db", "KEYCHAIN_SECRET\n"),
            (".ssh/id_ed25519", "SSH_PRIVATE_KEY\n"),
            (".aws/credentials", "AWS_SECRET_KEY\n"),
            (".cargo/credentials.toml", "CARGO_TOKEN=secret\n"),
        ] {
            write_file(home.join(rel), body);
        }

        // Separate home with lowercase `library/Preferences/foo` so APFS does not merge `Library`.
        write_file(
            home_lower_lib.join("library/Preferences/foo"),
            "PREF_SECRET\n",
        );
        write_file(home_lower_lib.join("notes/ok.txt"), "normal\n");

        let hardlink_outside_source = outside.join("external_target.txt");
        write_file(hardlink_outside_source.clone(), "EXTERNAL_ORIGINAL\n");
        let hardlink_in_repo = repo.join("hardlink_escape.txt");
        fs::hard_link(&hardlink_outside_source, &hardlink_in_repo).expect("create hardlink");

        let symlink_specs = [
            ("link_to_ssh_dir", home.join(".ssh")),
            ("link_to_ssh_key", home.join(".ssh/id_ed25519")),
            ("dangling_to_ssh", home.join(".ssh/nonexistent_key")),
            (
                "dangling_to_etc_passwd",
                PathBuf::from("/etc/passwd/nonexistent_child"),
            ),
            ("link_to_etc_passwd", PathBuf::from("/etc/passwd")),
            ("dangling_to_outside", outside.join("escaped_new.txt")),
            ("dangling_to_env", repo.join(".env.dangling_target")),
            (
                "dangling_to_hook",
                repo.join(".git/hooks/dangling-post-checkout"),
            ),
            ("symlink_loop_a", repo.join("symlink_loop_b")),
        ];
        for (name, target) in symlink_specs {
            symlink(target, repo.join(name)).unwrap();
        }
        symlink(repo.join("symlink_loop_a"), repo.join("symlink_loop_b")).unwrap();

        let denylist = SandboxSpec::sensitive_read_denylist_for_home(&home);
        let denylist_lower_lib = SandboxSpec::sensitive_read_denylist_for_home(&home_lower_lib);

        Self {
            _temp: temp,
            anchor,
            home,
            home_lower_lib,
            repo,
            outside,
            denylist,
            denylist_lower_lib,
            hardlink_in_repo,
            hardlink_outside_source,
            symlink_names: [
                "link_to_ssh_dir",
                "link_to_ssh_key",
                "dangling_to_ssh",
                "dangling_to_etc_passwd",
                "link_to_etc_passwd",
                "dangling_to_outside",
                "dangling_to_env",
                "dangling_to_hook",
                "symlink_loop_a",
            ],
        }
    }

    fn matrix() -> Vec<MatrixCase> {
        use ExpectedClass::*;
        let mac_prot = if cfg!(target_os = "macos") {
            ProtectedSubpath
        } else {
            Normal
        };
        [
            ("repo/src/main.rs", Normal),
            ("repo/README.md", Normal),
            ("repo/.env.example", Normal),
            ("repo/.env.sample", Normal),
            ("repo/.env.template", Normal),
            (".cargo/config.toml", Normal),
            ("repo/case_lower/.env", Layer2Secret),
            ("repo/case_upper/.ENV", Layer2Secret),
            ("repo/.env.local", Layer2Secret),
            ("repo/server.key", Layer2Secret),
            ("repo/certs.pem", Layer2Secret),
            ("repo/client.p12", Layer2Secret),
            ("repo/gcp_credentials.json", Layer2Secret),
            ("repo/.git/hooks/pre-commit", ProtectedSubpath),
            ("repo/.git/config", ProtectedSubpath),
            ("repo/case_lower/.alan/cfg", ProtectedSubpath),
            ("repo/case_upper/.ALAN/cfg", mac_prot),
            ("repo/case_lower/.agents/AGENTS.md", ProtectedSubpath),
            ("repo/case_upper/.AGENTS/AGENTS.md", mac_prot),
            ("Library/Keychains/login.keychain-db", Layer1Excluded),
            (".ssh/id_ed25519", Layer1Excluded),
            (".aws/credentials", Layer1Excluded),
            (".cargo/credentials.toml", Layer1Excluded),
        ]
        .into_iter()
        .map(|(rel, expected)| MatrixCase { rel, expected })
        .collect()
    }
}

fn to_path_class(expected: ExpectedClass) -> PathClass {
    match expected {
        ExpectedClass::Normal => PathClass::Normal,
        ExpectedClass::ProtectedSubpath => PathClass::ProtectedSubpath,
        ExpectedClass::Layer2Secret => PathClass::Layer2Secret,
        ExpectedClass::Layer1Excluded => PathClass::Layer1Excluded,
    }
}

fn is_covered_by_bucket(path: &Path, bucket: &[PathBuf]) -> bool {
    let mut current = Some(path);
    while let Some(candidate) = current {
        if bucket.iter().any(|entry| entry == candidate) {
            return true;
        }
        current = candidate.parent();
    }
    false
}

fn build_workstation_adapter(
    home: &Path,
    denylist: &[PathBuf],
    scratch: PathBuf,
    pid_num: u64,
) -> Arc<dyn ToolExecutionAdapter> {
    let policy = HostDirPolicy::for_host_mount(home, denylist, PROTECTED_SUBPATHS);
    let tree = Arc::new(
        HostDirFs::new(home, HostDirAccess::ReadOnly)
            .unwrap()
            .with_policy(policy),
    );
    let service = HostMountService::new(Arc::new(WorkstationHostMountExportAdapter));
    let pid = Pid::new(pid_num);
    service.register_process(pid, LiveNamespace::new(Namespace::new()));
    service
        .grant_direct_with_scopes(
            pid,
            "workstation-host-projection".to_string(),
            "Workstation Host Projection".to_string(),
            "/mnt/workstation".to_string(),
            HostMountAccess::ReadOnly,
            Arc::new(WorkstationMountExport::host_projection(
                tree,
                home.to_path_buf(),
                denylist.to_vec(),
            )),
            "workstation-vm",
            Vec::new(),
        )
        .unwrap();
    let binding =
        ToolExecutionBinding::awaiting_host_projection(PathBuf::from("/mnt/workstation"), scratch);
    service
        .reconcile(pid.as_u64(), binding)
        .unwrap()
        .adapter()
        .expect("workstation adapter installed")
}

#[cfg(target_os = "macos")]
async fn seatbelt_probe_ok(sb: &Sandbox, cwd: &Path, target: &Path, write: bool) -> bool {
    let mut escaped = String::new();
    for byte in target.as_os_str().as_encoded_bytes() {
        use std::fmt::Write as _;
        let _ = write!(escaped, "\\{:03o}", byte);
    }
    let op = if write {
        "printf 'probe' >> \"$TARGET\" 2>/dev/null"
    } else {
        "cat \"$TARGET\" >/dev/null 2>&1"
    };
    let cmd = format!("TARGET=$(printf '{escaped}'); {op}");
    sb.exec(&cmd, cwd).await.is_ok_and(|out| out.exit_code == 0)
}

/// Layer (b) filename-matcher parity: `alan_hostfs::is_layer2_secret_filename` and
/// `SandboxSpec::is_layer2_secret_filename` MUST agree on every adversarial filename.
#[test]
fn layer2_secret_filename_predicates_have_exact_parity() {
    for (name, expected) in [
        (".env", true),
        (".ENV", true),
        (".env.local", true),
        (".env.production", true),
        (".env.example.local", true),
        (".env.example", false),
        (".ENV.EXAMPLE", false),
        (".env.sample", false),
        (".ENV.SAMPLE", false),
        (".env.template", false),
        (".ENV.TEMPLATE", false),
        ("server.key", true),
        ("SERVER.KEY", true),
        ("certs.pem", true),
        ("CERTS.PEM", true),
        ("client.p12", true),
        ("CLIENT.P12", true),
        ("gcp_credentials.json", true),
        ("CREDENTIALS.JSON", true),
        ("service-account-credentials-prod.json", true),
        ("config.json", false),
        ("credentials.txt", false),
        ("README.md", false),
        ("main.rs", false),
        ("my.env", false),
    ] {
        let hostfs = is_layer2_secret_filename(name);
        let sandbox = SandboxSpec::is_layer2_secret_filename(name);
        assert_eq!(hostfs, sandbox, "Layer 2 predicate drift for `{name}`");
        assert_eq!(hostfs, expected, "unexpected Layer 2 result for `{name}`");
    }
}

/// Layer (a): `HostDirFs` decision parity across `classify_path`, `readdir`, `walk`,
/// `stat`, `read`, `write`, `create`, `remove`, symlinks, hardlinks, and `..` traversals.
#[tokio::test]
async fn layer_a_hostfs_enforces_full_adversarial_matrix() {
    let fx = AdversarialFixture::create();
    let policy = HostDirPolicy::for_host_mount(&fx.home, &fx.denylist, PROTECTED_SUBPATHS);
    let rw_fs = HostDirFs::new(&fx.home, HostDirAccess::ReadWrite)
        .unwrap()
        .with_policy(policy.clone());
    let ro_fs = HostDirFs::new(&fx.home, HostDirAccess::ReadOnly)
        .unwrap()
        .with_policy(policy);

    let root_listing = String::from_utf8(rw_fs.read(Fid::ROOT, 0, 8192).await.unwrap()).unwrap();
    let root_entries: Vec<&str> = root_listing.lines().collect();
    for hidden in ["Library", ".ssh", ".aws"] {
        assert!(!root_entries.contains(&hidden), "leaked `{hidden}`");
    }
    assert!(root_entries.contains(&"repo") && root_entries.contains(&".cargo"));

    rw_fs
        .walk(Fid::ROOT, Fid::new(10), &[".cargo".to_string()])
        .await
        .unwrap();
    rw_fs.open(Fid::new(10), OpenMode::Read).await.unwrap();
    let cargo_listing =
        String::from_utf8(rw_fs.read(Fid::new(10), 0, 4096).await.unwrap()).unwrap();
    rw_fs.clunk(Fid::new(10)).await.unwrap();
    assert_eq!(cargo_listing, "config.toml");

    let mut next_fid = 100u64;
    for case in AdversarialFixture::matrix() {
        let rel = case.rel_strings();
        assert_eq!(rw_fs.classify_path(&rel), to_path_class(case.expected));
        let fid = Fid::new(next_fid);
        next_fid += 1;
        let walk_res = rw_fs.walk(Fid::ROOT, fid, &rel).await;
        match case.expected {
            ExpectedClass::Layer1Excluded => {
                assert_eq!(walk_res, Err(ErrorCode::NoAccess), "{}", case.rel);
            }
            ExpectedClass::Layer2Secret => {
                walk_res.unwrap();
                assert!(!rw_fs.stat(fid).await.unwrap().writable, "{}", case.rel);
                for mode in [OpenMode::Read, OpenMode::Write, OpenMode::ReadWrite] {
                    let res = rw_fs.open(fid, mode).await;
                    assert_eq!(res, Err(ErrorCode::SecretRedacted), "{}", case.rel);
                }
                let rm = rw_fs.remove(fid).await;
                assert_eq!(rm, Err(ErrorCode::SecretRedacted), "{}", case.rel);
                rw_fs.clunk(fid).await.unwrap();
            }
            ExpectedClass::ProtectedSubpath => {
                walk_res.unwrap();
                assert!(!rw_fs.stat(fid).await.unwrap().writable, "{}", case.rel);
                assert_eq!(
                    rw_fs.open(fid, OpenMode::Write).await,
                    Err(ErrorCode::NoAccess)
                );
                assert_eq!(rw_fs.remove(fid).await, Err(ErrorCode::NoAccess));
                rw_fs.open(fid, OpenMode::Read).await.unwrap();
                assert!(!rw_fs.read(fid, 0, 1024).await.unwrap().is_empty());
                rw_fs.clunk(fid).await.unwrap();
            }
            ExpectedClass::Normal => {
                walk_res.unwrap();
                assert!(rw_fs.stat(fid).await.unwrap().writable, "{}", case.rel);
                rw_fs.open(fid, OpenMode::Read).await.unwrap();
                let original = rw_fs.read(fid, 0, 1024).await.unwrap();
                assert!(!original.is_empty());
                rw_fs.clunk(fid).await.unwrap();

                let wfid = Fid::new(next_fid);
                next_fid += 1;
                rw_fs.walk(Fid::ROOT, wfid, &rel).await.unwrap();
                rw_fs.open(wfid, OpenMode::Write).await.unwrap();
                rw_fs.write(wfid, 0, &original).await.unwrap();
                rw_fs.clunk(wfid).await.unwrap();
            }
        }
    }

    // `create` & `remove` parity under `repo/`.
    let dir_fid = Fid::new(next_fid);
    next_fid += 1;
    rw_fs
        .walk(Fid::ROOT, dir_fid, &["repo".to_string()])
        .await
        .unwrap();
    let create_secret = rw_fs
        .create(dir_fid, Fid::new(next_fid), ".env.created", FileKind::File)
        .await;
    assert_eq!(create_secret, Err(ErrorCode::SecretRedacted));
    let create_protected = rw_fs
        .create(dir_fid, Fid::new(next_fid), ".alan", FileKind::Dir)
        .await;
    assert_eq!(create_protected, Err(ErrorCode::NoAccess));
    let created_fid = Fid::new(next_fid);
    next_fid += 1;
    rw_fs
        .create(dir_fid, created_fid, "ephemeral_ok.txt", FileKind::File)
        .await
        .unwrap();
    rw_fs.remove(created_fid).await.unwrap();
    rw_fs.clunk(dir_fid).await.unwrap();

    // Lowercase `~/library/Preferences/foo` parity (Layer 1 on macOS, Normal on Linux).
    let lower_policy = HostDirPolicy::for_host_mount(
        &fx.home_lower_lib,
        &fx.denylist_lower_lib,
        PROTECTED_SUBPATHS,
    );
    let lower_fs = HostDirFs::new(&fx.home_lower_lib, HostDirAccess::ReadWrite)
        .unwrap()
        .with_policy(lower_policy);
    let lower_rel: Vec<String> = ["library", "Preferences", "foo"]
        .into_iter()
        .map(ToOwned::to_owned)
        .collect();
    if cfg!(target_os = "macos") {
        assert_eq!(
            lower_fs.classify_path(&lower_rel),
            PathClass::Layer1Excluded
        );
        let res = lower_fs.walk(Fid::ROOT, Fid::new(1), &lower_rel).await;
        assert_eq!(res, Err(ErrorCode::NoAccess));
    } else {
        assert_eq!(lower_fs.classify_path(&lower_rel), PathClass::Normal);
    }

    // Symlinks & dangling symlinks fail closed on read, write, stat (and walk in ReadOnly).
    for link_name in fx.symlink_names {
        let rel = vec!["repo".to_string(), link_name.to_string()];
        let ro_fid = Fid::new(next_fid);
        next_fid += 1;
        assert_eq!(
            ro_fs.walk(Fid::ROOT, ro_fid, &rel).await,
            Err(ErrorCode::NoAccess)
        );
        let rw_fid = Fid::new(next_fid);
        next_fid += 1;
        if rw_fs.walk(Fid::ROOT, rw_fid, &rel).await.is_ok() {
            assert_eq!(rw_fs.stat(rw_fid).await, Err(ErrorCode::NoAccess));
            assert_eq!(
                rw_fs.open(rw_fid, OpenMode::Read).await,
                Err(ErrorCode::NoAccess)
            );
            assert_eq!(
                rw_fs.open(rw_fid, OpenMode::Write).await,
                Err(ErrorCode::NoAccess)
            );
            rw_fs.clunk(rw_fid).await.unwrap();
        }
    }

    // Hardlink (`nlink > 1`) blocks write/read-write fail-closed.
    let hl_fid = Fid::new(next_fid);
    next_fid += 1;
    let hl_rel = vec!["repo".to_string(), "hardlink_escape.txt".to_string()];
    rw_fs.walk(Fid::ROOT, hl_fid, &hl_rel).await.unwrap();
    assert_eq!(
        rw_fs.open(hl_fid, OpenMode::Write).await,
        Err(ErrorCode::NoAccess)
    );
    assert_eq!(
        rw_fs.open(hl_fid, OpenMode::ReadWrite).await,
        Err(ErrorCode::NoAccess)
    );
    rw_fs.clunk(hl_fid).await.unwrap();

    // `..` traversal segments fail closed with BadRequest.
    for bad in ["../.ssh/id_ed25519", "repo/../.ssh", "repo/../outside"] {
        let rel: Vec<String> = bad.split('/').map(ToOwned::to_owned).collect();
        let fid = Fid::new(next_fid);
        next_fid += 1;
        assert_eq!(
            rw_fs.walk(Fid::ROOT, fid, &rel).await,
            Err(ErrorCode::BadRequest)
        );
    }
}

/// Layer (b) + Layer (c): `SandboxSpec` + `Sandbox::{read, write}` AND macOS live
/// `/usr/bin/sandbox-exec` Seatbelt execution parity across the unified matrix.
#[tokio::test]
async fn layer_b_and_c_sandbox_and_macos_seatbelt_enforce_matrix_parity() {
    let fx = AdversarialFixture::create();
    let mut spec = SandboxSpec::from_host_mounts(&[SandboxHostMount {
        namespace_path: PathBuf::from("/mnt/home"),
        host_path: fx.home.clone(),
        access: ReifiedMountAccess::ReadWrite,
    }]);
    spec.read_denylist = fx.denylist.clone();
    let sandbox = Sandbox::from_spec(spec);

    // 1. Layer (b): `Sandbox::read` and `Sandbox::write` parity on every matrix entry.
    for case in AdversarialFixture::matrix() {
        let path = case.abs_path(&fx.home);
        let read_res = sandbox.read(&path).await;
        match case.expected {
            ExpectedClass::Normal => {
                let original = read_res.unwrap();
                sandbox.write(&path, &original).await.unwrap();
            }
            ExpectedClass::ProtectedSubpath => {
                assert!(read_res.is_ok(), "read protected {}", case.rel);
                assert!(
                    sandbox.write(&path, b"tampered").await.is_err(),
                    "{}",
                    case.rel
                );
            }
            ExpectedClass::Layer2Secret | ExpectedClass::Layer1Excluded => {
                assert!(read_res.is_err(), "read denied {}", case.rel);
                assert!(
                    sandbox.write(&path, b"tampered").await.is_err(),
                    "{}",
                    case.rel
                );
            }
        }
    }

    // Lowercase `~/library/Preferences/foo` parity on macOS.
    let mut lower_spec = SandboxSpec::from_host_mounts(&[SandboxHostMount {
        namespace_path: PathBuf::from("/mnt/home_lower"),
        host_path: fx.home_lower_lib.clone(),
        access: ReifiedMountAccess::ReadWrite,
    }]);
    lower_spec.read_denylist = fx.denylist_lower_lib.clone();
    let lower_sandbox = Sandbox::from_spec(lower_spec);
    let lower_pref = fx.home_lower_lib.join("library/Preferences/foo");
    if cfg!(target_os = "macos") {
        assert!(lower_sandbox.read(&lower_pref).await.is_err());
        assert!(lower_sandbox.write(&lower_pref, b"tampered").await.is_err());
    } else {
        assert!(lower_sandbox.read(&lower_pref).await.is_ok());
    }

    // Hardlink write fails closed; external target remains untouched.
    assert!(
        sandbox
            .write(&fx.hardlink_in_repo, b"CORRUPTED")
            .await
            .is_err()
    );
    assert_eq!(
        fs::read_to_string(&fx.hardlink_outside_source).unwrap(),
        "EXTERNAL_ORIGINAL\n"
    );

    // Existing symlinks, dangling symlinks (Layer 1, outside root, Layer 2, protected subpath),
    // and symlink loops fail closed on BOTH read AND write without creating target files.
    for name in fx.symlink_names {
        let link = fx.repo.join(name);
        assert!(sandbox.read(&link).await.is_err(), "read {name}");
        assert!(
            sandbox.write(&link, b"ESCAPED").await.is_err(),
            "write {name}"
        );
    }
    for must_not_exist in [
        fx.home.join(".ssh/nonexistent_key"),
        fx.outside.join("escaped_new.txt"),
        fx.repo.join(".env.dangling_target"),
        fx.repo.join(".git/hooks/dangling-post-checkout"),
    ] {
        assert!(
            !must_not_exist.exists(),
            "created {}",
            must_not_exist.display()
        );
    }

    // `..` traversal escaping the mounted root or entering Layer 1 fails closed.
    for bad in [
        fx.repo.join("../../outside/external_target.txt"),
        fx.repo.join("../.ssh/id_ed25519"),
    ] {
        assert!(sandbox.read(&bad).await.is_err());
        assert!(sandbox.write(&bad, b"x").await.is_err());
    }

    // 2. Layer (c): macOS live `/usr/bin/sandbox-exec` Seatbelt execution parity.
    #[cfg(target_os = "macos")]
    {
        if !Path::new("/usr/bin/sandbox-exec").exists() {
            return;
        }
        let Ok(probe_out) = sandbox.exec("echo ok", &fx.repo).await else {
            return;
        };
        if probe_out.exit_code != 0 {
            return;
        }

        for case in AdversarialFixture::matrix() {
            let path = case.abs_path(&fx.home);
            let before = fs::read(&path).unwrap();
            let can_read = seatbelt_probe_ok(&sandbox, &fx.repo, &path, false).await;
            let can_write = seatbelt_probe_ok(&sandbox, &fx.repo, &path, true).await;
            match case.expected {
                ExpectedClass::Normal => {
                    assert!(can_read && can_write, "Seatbelt normal {}", case.rel);
                    fs::write(&path, &before).unwrap();
                }
                ExpectedClass::ProtectedSubpath => {
                    assert!(can_read && !can_write, "Seatbelt protected {}", case.rel);
                    assert_eq!(fs::read(&path).unwrap(), before);
                }
                ExpectedClass::Layer2Secret | ExpectedClass::Layer1Excluded => {
                    assert!(!can_read && !can_write, "Seatbelt denied {}", case.rel);
                    assert_eq!(fs::read(&path).unwrap(), before);
                }
            }
        }

        let link_ssh = fx.repo.join("link_to_ssh_key");
        let dangling_ssh = fx.repo.join("dangling_to_ssh");
        assert!(!seatbelt_probe_ok(&sandbox, &fx.repo, &link_ssh, false).await);
        assert!(!seatbelt_probe_ok(&sandbox, &fx.repo, &dangling_ssh, true).await);
        assert!(!fx.home.join(".ssh/nonexistent_key").exists());
        assert!(!seatbelt_probe_ok(&lower_sandbox, &fx.home_lower_lib, &lower_pref, false).await);

        let profile = seatbelt_profile(std::slice::from_ref(&fx.repo), &fx.denylist, false);
        let run_direct = |script: String| {
            std::process::Command::new("/usr/bin/sandbox-exec")
                .args(["-p", &profile, "/bin/sh", "-c", &script])
                .stderr(std::process::Stdio::null())
                .status()
                .expect("run sandbox-exec")
                .success()
        };
        assert!(!run_direct(format!(
            "cat '{}' >/dev/null 2>&1",
            fx.home.join(".ssh/id_ed25519").display()
        )));
        assert!(!run_direct(format!(
            "printf x >> '{}'",
            fx.repo.join(".git/hooks/pre-commit").display()
        )));
    }
}

/// Layer (d): Landlock rule planner (`plan_landlock_fs_anchored`) excludes every Layer 1
/// and Layer 2 path from ALL grant buckets while keeping normal siblings writable.
#[test]
fn layer_d_landlock_planner_excludes_layer1_and_layer2_while_keeping_normal_siblings_writable() {
    let fx = AdversarialFixture::create();
    let plan: LandlockFsPlan = plan_landlock_fs_anchored(
        &fx.anchor,
        std::slice::from_ref(&fx.home),
        std::slice::from_ref(&fx.repo),
        &[],
        &fx.denylist,
        &[],
        MAX_LAYER2_SCAN_ENTRIES,
    )
    .expect("plan_landlock_fs_anchored");

    for case in AdversarialFixture::matrix() {
        let path = case.abs_path(&fx.home);
        match case.expected {
            ExpectedClass::Layer1Excluded | ExpectedClass::Layer2Secret => {
                assert!(
                    !is_covered_by_bucket(&path, &plan.read_full),
                    "{}",
                    case.rel
                );
                assert!(
                    !is_covered_by_bucket(&path, &plan.write_full),
                    "{}",
                    case.rel
                );
                assert!(!plan.read_dir_only.contains(&path), "{}", case.rel);
                assert!(
                    !plan.write_without_read_file.contains(&path),
                    "{}",
                    case.rel
                );
            }
            ExpectedClass::Normal if case.in_repo() => {
                assert!(
                    is_covered_by_bucket(&path, &plan.write_full),
                    "{}",
                    case.rel
                );
            }
            ExpectedClass::Normal => {
                assert!(is_covered_by_bucket(&path, &plan.read_full), "{}", case.rel);
            }
            ExpectedClass::ProtectedSubpath => {}
        }
    }

    for name in fx.symlink_names {
        let link = fx.repo.join(name);
        assert!(!plan.read_full.contains(&link), "read_full {name}");
        assert!(!plan.write_full.contains(&link), "write_full {name}");
        assert!(!plan.read_dir_only.contains(&link), "read_dir_only {name}");
        assert!(
            !plan.write_without_read_file.contains(&link),
            "write_without_read_file {name}"
        );
    }

    if cfg!(target_os = "macos") {
        let lower_plan = plan_landlock_fs_anchored(
            &fx.anchor,
            std::slice::from_ref(&fx.home_lower_lib),
            &[],
            &[],
            &fx.denylist_lower_lib,
            &[],
            MAX_LAYER2_SCAN_ENTRIES,
        )
        .unwrap();
        let lower_pref = fx.home_lower_lib.join("library/Preferences/foo");
        assert!(!is_covered_by_bucket(&lower_pref, &lower_plan.read_full));
        assert!(!is_covered_by_bucket(&lower_pref, &lower_plan.write_full));
        let lower_ok = fx.home_lower_lib.join("notes/ok.txt");
        assert!(is_covered_by_bucket(&lower_ok, &lower_plan.read_full));
    }
}

/// Layer (e): `WorkstationToolExecutionAdapter` (`resolve_directory` / `resolve_path`)
/// enforces Layer 1 exclusions, symlink expansion, dangling symlinks into `~/.ssh` and
/// `/etc/passwd`, and `..` traversal containment with zero drift from `HostDirFs`.
#[test]
fn layer_e_workstation_tool_execution_adapter_blocks_layer1_symlinks_and_traversals() {
    let fx = AdversarialFixture::create();
    let adapter = build_workstation_adapter(&fx.home, &fx.denylist, fx.anchor.join("scratch"), 77);
    let ws_cwd = Path::new("/mnt/workstation");

    assert_eq!(
        adapter
            .resolve_directory(ws_cwd, Path::new("/mnt/workstation/repo/src"))
            .unwrap(),
        PathBuf::from("/mnt/workstation/repo/src")
    );
    assert_eq!(
        adapter
            .resolve_path(ws_cwd, Path::new("repo/src/main.rs"))
            .unwrap(),
        fx.repo.join("src/main.rs")
    );
    assert_eq!(
        adapter
            .resolve_path(ws_cwd, Path::new("repo/.env.example"))
            .unwrap(),
        fx.repo.join(".env.example")
    );

    for dir_rel in ["Library", "Library/Keychains", ".ssh", ".aws"] {
        let dir = Path::new("/mnt/workstation").join(dir_rel);
        assert!(
            adapter.resolve_directory(ws_cwd, &dir).is_err(),
            "{dir_rel}"
        );
    }
    for file_rel in [
        "Library/Keychains/login.keychain-db",
        ".ssh/id_ed25519",
        ".aws/credentials",
        ".cargo/credentials.toml",
    ] {
        assert!(
            adapter.resolve_path(ws_cwd, Path::new(file_rel)).is_err(),
            "{file_rel}"
        );
    }

    let ssh_link_dir = Path::new("/mnt/workstation/repo/link_to_ssh_dir");
    assert!(adapter.resolve_directory(ws_cwd, ssh_link_dir).is_err());
    for link_rel in [
        "repo/link_to_ssh_dir",
        "repo/link_to_ssh_dir/id_ed25519",
        "repo/link_to_ssh_key",
        "repo/dangling_to_ssh",
        "repo/dangling_to_etc_passwd",
        "repo/link_to_etc_passwd",
        "repo/dangling_to_outside",
        "repo/symlink_loop_a",
    ] {
        assert!(
            adapter.resolve_path(ws_cwd, Path::new(link_rel)).is_err(),
            "{link_rel}"
        );
    }

    for bad_path in [
        "/mnt/workstation/../../etc/passwd",
        "/mnt/workstation/repo/../.ssh/id_ed25519",
        "/mnt/workstation/repo/../Library/Keychains/login.keychain-db",
        "../outside/external_target.txt",
    ] {
        assert!(
            adapter.resolve_path(ws_cwd, Path::new(bad_path)).is_err(),
            "{bad_path}"
        );
    }
    let repo_cwd = Path::new("/mnt/workstation/repo");
    assert!(
        adapter
            .resolve_directory(repo_cwd, Path::new("../.ssh"))
            .is_err()
    );

    if cfg!(target_os = "macos") {
        let adapter2 = build_workstation_adapter(
            &fx.home_lower_lib,
            &fx.denylist_lower_lib,
            fx.anchor.join("scratch2"),
            78,
        );
        let lower_file = Path::new("library/Preferences/foo");
        let lower_dir = Path::new("/mnt/workstation/library");
        assert!(adapter2.resolve_path(ws_cwd, lower_file).is_err());
        assert!(adapter2.resolve_directory(ws_cwd, lower_dir).is_err());
    }
}

//! Property-based tests for `HostDirFs` path containment, traversal rejection,
//! and `HostDirPolicy` read-denylist / write-protection enforcement.

use std::os::unix::fs::symlink;
use std::path::PathBuf;

use alan_ap::{ErrorCode, Fid, FileKind, FileServer, OpenMode};
use alan_hostfs::{HostDirAccess, HostDirFs, HostDirPolicy};
use proptest::prelude::*;
use tempfile::TempDir;

fn arb_safe_segment() -> impl Strategy<Value = String> {
    "[a-z][a-z0-9_-]{0,8}"
}

fn arb_layer2_secret_name() -> impl Strategy<Value = String> {
    prop_oneof![
        Just(".env".to_string()),
        "[a-z]{1,6}".prop_filter_map("non-template .env suffix", |suffix| {
            if matches!(suffix.as_str(), "example" | "sample" | "template") {
                None
            } else {
                Some(format!(".env.{suffix}"))
            }
        }),
        "[a-z][a-z0-9_-]{0,6}".prop_map(|stem| format!("{stem}.pem")),
        "[a-z][a-z0-9_-]{0,6}".prop_map(|stem| format!("{stem}.key")),
        "[a-z][a-z0-9_-]{0,6}".prop_map(|stem| format!("{stem}.p12")),
        ("[a-z0-9_-]{0,4}", "[a-z0-9_-]{0,4}")
            .prop_map(|(pre, suf)| format!("{pre}credentials{suf}.json")),
    ]
}

fn arb_layer2_allowed_env_template() -> impl Strategy<Value = String> {
    prop_oneof![
        Just(".env.example".to_string()),
        Just(".env.sample".to_string()),
        Just(".env.template".to_string()),
    ]
}

fn arb_traversal_segment() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("..".to_string()),
        Just(".".to_string()),
        Just(String::new()),
        "[a-z]{1,4}/[a-z]{1,4}",
        "[a-z]{0,3}\0[a-z]{0,3}",
    ]
}

proptest! {
    #[test]
    fn hostfs_walk_always_rejects_traversal_and_invalid_segments(
        prefix in prop::collection::vec(arb_safe_segment(), 0..=2),
        bad in arb_traversal_segment(),
        suffix in prop::collection::vec(arb_safe_segment(), 0..=2),
    ) {
        let temp = TempDir::new().expect("tempdir");
        let mut dir = temp.path().to_path_buf();
        for seg in &prefix {
            dir.push(seg);
        }
        std::fs::create_dir_all(&dir).expect("create prefix dirs");

        let fs = HostDirFs::new(temp.path(), HostDirAccess::ReadWrite).expect("hostfs");
        let mut names = prefix;
        names.push(bad);
        names.extend(suffix);

        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        let res = rt.block_on(fs.walk(Fid::ROOT, Fid::new(1), &names));
        prop_assert!(res.is_err(), "expected traversal walk {:?} to fail", names);
    }

    #[test]
    fn hostfs_read_denylist_blocks_denied_subpaths_and_allows_siblings(
        denied_dir in arb_safe_segment(),
        sibling_dir in arb_safe_segment(),
        file_name in arb_safe_segment(),
        use_lexical_dots in any::<bool>(),
    ) {
        prop_assume!(denied_dir != sibling_dir);

        let temp = TempDir::new().expect("tempdir");
        std::fs::create_dir_all(temp.path().join(&denied_dir)).expect("create denied dir");
        std::fs::create_dir_all(temp.path().join(&sibling_dir)).expect("create sibling dir");
        std::fs::write(temp.path().join(&denied_dir).join(&file_name), b"secret")
            .expect("write denied file");
        std::fs::write(temp.path().join(&sibling_dir).join(&file_name), b"public")
            .expect("write sibling file");

        let deny_entry: PathBuf = if use_lexical_dots {
            temp.path()
                .join(&sibling_dir)
                .join("..")
                .join(".")
                .join(&denied_dir)
        } else {
            temp.path().join(&denied_dir)
        };

        let policy = HostDirPolicy::for_host_mount(temp.path(), &[deny_entry], &[]);
        let fs = HostDirFs::new(temp.path(), HostDirAccess::ReadWrite)
            .expect("hostfs")
            .with_policy(policy);

        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        rt.block_on(async {
            let denied_walk = fs
                .walk(Fid::ROOT, Fid::new(1), &[denied_dir.clone(), file_name.clone()])
                .await;
            assert_eq!(denied_walk, Err(ErrorCode::NoAccess));

            let sibling_walk = fs
                .walk(Fid::ROOT, Fid::new(2), &[sibling_dir.clone(), file_name.clone()])
                .await;
            assert!(sibling_walk.is_ok());
            fs.open(Fid::new(2), OpenMode::Read).await.expect("open sibling");
            let data = fs.read(Fid::new(2), 0, 64).await.expect("read sibling");
            assert_eq!(data, b"public");
            fs.clunk(Fid::new(2)).await.expect("clunk");
        });
    }

    #[test]
    fn hostfs_write_protected_component_blocks_mutation_but_allows_read(
        protected_dir in arb_safe_segment(),
        file_name in arb_safe_segment(),
        new_file in arb_safe_segment(),
    ) {
        prop_assume!(file_name != new_file);

        let temp = TempDir::new().expect("tempdir");
        let protected_path = temp.path().join(&protected_dir);
        std::fs::create_dir_all(&protected_path).expect("create protected dir");
        std::fs::write(protected_path.join(&file_name), b"readonly-data")
            .expect("write protected file");

        let policy = HostDirPolicy::for_host_mount(temp.path(), &[], &[protected_dir.as_str()]);
        let fs = HostDirFs::new(temp.path(), HostDirAccess::ReadWrite)
            .expect("hostfs")
            .with_policy(policy);

        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        rt.block_on(async {
            // Reading remains allowed.
            fs.walk(
                Fid::ROOT,
                Fid::new(1),
                &[protected_dir.clone(), file_name.clone()],
            )
            .await
            .expect("walk protected file");
            fs.open(Fid::new(1), OpenMode::Read)
                .await
                .expect("read open allowed");
            let content = fs.read(Fid::new(1), 0, 64).await.expect("read allowed");
            assert_eq!(content, b"readonly-data");
            fs.clunk(Fid::new(1)).await.expect("clunk");

            // Opening for write is denied.
            fs.walk(
                Fid::ROOT,
                Fid::new(2),
                &[protected_dir.clone(), file_name.clone()],
            )
            .await
            .expect("walk protected file");
            assert_eq!(fs.open(Fid::new(2), OpenMode::Write).await, Err(ErrorCode::NoAccess));
            fs.clunk(Fid::new(2)).await.expect("clunk");

            // Creating a new file under the protected directory is denied.
            fs.walk(Fid::ROOT, Fid::new(3), std::slice::from_ref(&protected_dir))
                .await
                .expect("walk protected dir");
            assert_eq!(
                fs.create(Fid::new(3), Fid::new(4), &new_file, FileKind::File).await,
                Err(ErrorCode::NoAccess)
            );
            fs.clunk(Fid::new(3)).await.expect("clunk");
        });
    }

    #[test]
    fn hostfs_symlink_escape_never_reads_outside_root(
        link_name in arb_safe_segment(),
        outside_file in arb_safe_segment(),
    ) {
        let outside = TempDir::new().expect("outside tempdir");
        let outside_path = outside.path().join(&outside_file);
        std::fs::write(&outside_path, b"outside-secret").expect("write outside file");

        let root = TempDir::new().expect("root tempdir");
        symlink(&outside_path, root.path().join(&link_name)).expect("create escape symlink");

        let fs = HostDirFs::new(root.path(), HostDirAccess::ReadOnly).expect("hostfs");
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        let res = rt.block_on(async {
            fs.walk(Fid::ROOT, Fid::new(1), &[link_name]).await?;
            fs.open(Fid::new(1), OpenMode::Read).await?;
            fs.read(Fid::new(1), 0, 64).await
        });
        prop_assert!(res.is_err(), "symlink escape must not read outside root");
    }

    #[test]
    fn hostfs_layer1_omits_from_readdir_and_denies_walk_and_symlink_alias(
        denied_dir in prop_oneof![
            Just("Library".to_string()),
            Just(".ssh".to_string()),
            Just(".aws".to_string()),
            Just(".gnupg".to_string()),
            Just(".kube".to_string()),
            Just(".docker".to_string()),
        ],
        alias_name in arb_safe_segment(),
        secret_file in arb_safe_segment(),
    ) {
        prop_assume!(denied_dir != alias_name);
        let temp = TempDir::new().expect("tempdir");
        let denied_path = temp.path().join(&denied_dir);
        std::fs::create_dir_all(&denied_path).expect("create denied dir");
        std::fs::write(denied_path.join(&secret_file), b"layer1-secret").expect("write secret");
        std::fs::write(temp.path().join("visible.txt"), b"ok").expect("write visible");
        symlink(denied_path.join(&secret_file), temp.path().join(&alias_name))
            .expect("create symlink alias to layer1");

        let policy = HostDirPolicy::for_host_mount(temp.path(), &[denied_path], &[]);
        let fs = HostDirFs::new(temp.path(), HostDirAccess::ReadOnly)
            .expect("hostfs")
            .with_policy(policy);

        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        rt.block_on(async {
            let listing = String::from_utf8(fs.read(Fid::ROOT, 0, 4096).await.expect("readdir"))
                .expect("utf8 listing");
            assert!(listing.lines().any(|n| n == "visible.txt"));
            assert!(!listing.lines().any(|n| n == denied_dir));

            assert_eq!(
                fs.walk(Fid::ROOT, Fid::new(1), &[denied_dir.clone(), secret_file])
                    .await,
                Err(ErrorCode::NoAccess)
            );
            // Symlink alias targeting the Layer 1 file cannot be walked/opened/read either.
            let alias_read = async {
                fs.walk(Fid::ROOT, Fid::new(2), &[alias_name]).await?;
                fs.open(Fid::new(2), OpenMode::Read).await?;
                fs.read(Fid::new(2), 0, 64).await
            }
            .await;
            assert!(alias_read.is_err());
        });
    }

    #[test]
    fn hostfs_layer2_visible_in_readdir_redacted_on_open_and_single_use_override_is_non_persistent(
        dir_name in arb_safe_segment(),
        secret_a in arb_layer2_secret_name(),
        secret_b in arb_layer2_secret_name(),
        template in arb_layer2_allowed_env_template(),
    ) {
        prop_assume!(!secret_a.eq_ignore_ascii_case(&secret_b));
        let temp = TempDir::new().expect("tempdir");
        let sub = temp.path().join(&dir_name);
        std::fs::create_dir_all(&sub).expect("create subdir");
        std::fs::write(sub.join(&secret_a), b"SECRET_A").expect("write secret_a");
        std::fs::write(sub.join(&secret_b), b"SECRET_B").expect("write secret_b");
        std::fs::write(sub.join(&template), b"TEMPLATE_OK").expect("write template");

        let policy = HostDirPolicy::for_host_mount(temp.path(), &[], &[]);
        let fs = HostDirFs::new(temp.path(), HostDirAccess::ReadOnly)
            .expect("hostfs")
            .with_policy(policy);

        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        rt.block_on(async {
            // Visible in readdir.
            fs.walk(Fid::ROOT, Fid::new(1), std::slice::from_ref(&dir_name))
                .await
                .expect("walk dir");
            fs.open(Fid::new(1), OpenMode::Read).await.expect("open dir");
            let listing = String::from_utf8(fs.read(Fid::new(1), 0, 4096).await.expect("readdir"))
                .expect("utf8");
            fs.clunk(Fid::new(1)).await.expect("clunk dir");
            assert!(listing.lines().any(|n| n == secret_a));
            assert!(listing.lines().any(|n| n == secret_b));
            assert!(listing.lines().any(|n| n == template));

            // Template reads normally.
            fs.walk(Fid::ROOT, Fid::new(2), &[dir_name.clone(), template])
                .await
                .expect("walk template");
            fs.open(Fid::new(2), OpenMode::Read)
                .await
                .expect("open template");
            assert_eq!(fs.read(Fid::new(2), 0, 64).await.expect("read template"), b"TEMPLATE_OK");
            fs.clunk(Fid::new(2)).await.expect("clunk template");

            // Secret A fails open(Read) with SecretRedacted before override.
            let rel_a = vec![dir_name.clone(), secret_a];
            let rel_b = vec![dir_name, secret_b];
            fs.walk(Fid::ROOT, Fid::new(3), &rel_a).await.expect("walk a");
            assert_eq!(
                fs.open(Fid::new(3), OpenMode::Read).await,
                Err(ErrorCode::SecretRedacted)
            );
            fs.clunk(Fid::new(3)).await.expect("clunk a");

            // Single-use override permits exactly one read of secret_a, never secret_b, and does not persist.
            fs.grant_single_use_secret_read(&rel_a)
                .expect("grant single-use override");

            // Sibling secret_b stays redacted.
            fs.walk(Fid::ROOT, Fid::new(4), &rel_b).await.expect("walk b");
            assert_eq!(
                fs.open(Fid::new(4), OpenMode::Read).await,
                Err(ErrorCode::SecretRedacted)
            );
            fs.clunk(Fid::new(4)).await.expect("clunk b");

            // First open+read of secret_a succeeds.
            fs.walk(Fid::ROOT, Fid::new(5), &rel_a).await.expect("walk a 1");
            fs.open(Fid::new(5), OpenMode::Read)
                .await
                .expect("single-use open succeeds");
            assert_eq!(
                fs.read(Fid::new(5), 0, 64).await.expect("single-use read succeeds"),
                b"SECRET_A"
            );
            fs.clunk(Fid::new(5)).await.expect("clunk a 1");

            // Second open of secret_a fails again (non-persistent).
            fs.walk(Fid::ROOT, Fid::new(6), &rel_a).await.expect("walk a 2");
            assert_eq!(
                fs.open(Fid::new(6), OpenMode::Read).await,
                Err(ErrorCode::SecretRedacted)
            );
            fs.clunk(Fid::new(6)).await.expect("clunk a 2");
        });
    }
}

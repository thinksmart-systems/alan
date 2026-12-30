use alan_ap::{ErrorCode, Fid, FileServer, OpenMode};

use crate::{HostDirAccess, HostDirFs, HostDirPolicy, PathClass};

#[test]
fn read_allowed_subpaths_classifies_root_ancestors_descendants_and_denies_siblings() {
    let dir = tempfile::tempdir().unwrap();
    let policy = HostDirPolicy::for_host_mount(
        dir.path(),
        &[
            dir.path().join(".ssh"),
            dir.path().join("Projects/private-vault"),
            dir.path().join(".cargo/credentials"),
        ],
        &[".git", ".alan"],
    )
    .with_read_allowed_subpaths(vec![
        vec!["Projects".into()],
        vec!["Documents".into(), "work".into()],
        vec!["Projects".into()], // duplicate deduplicated cleanly
    ]);

    let cases: &[(&[&str], PathClass)] = &[
        // Mount root and strict ancestor prefixes remain traversable.
        (&[], PathClass::Normal),
        (&["Documents"], PathClass::Normal),
        // Allowed subpaths and descendants keep full precedence.
        (&["Projects"], PathClass::Normal),
        (&["Projects", "alan", "Cargo.toml"], PathClass::Normal),
        (
            &["Projects", "alan", ".git", "HEAD"],
            PathClass::ProtectedSubpath,
        ),
        (&["Projects", "alan", ".env"], PathClass::Layer2Secret),
        (&["Projects", "alan", "tls.key"], PathClass::Layer2Secret),
        (&["Documents", "work"], PathClass::Normal),
        (&["Documents", "work", "notes.md"], PathClass::Normal),
        (
            &["Documents", "work", ".env.production"],
            PathClass::Layer2Secret,
        ),
        // Layer 1 exclusions still outrank allowlisted subtrees.
        (&["Projects", "private-vault"], PathClass::Layer1Excluded),
        (
            &["Projects", "private-vault", "notes.txt"],
            PathClass::Layer1Excluded,
        ),
        // Non-allowlisted siblings and sibling subdirs classify as Layer1Excluded.
        (&["Downloads"], PathClass::Layer1Excluded),
        (&["Downloads", "report.pdf"], PathClass::Layer1Excluded),
        (&["secret.txt"], PathClass::Layer1Excluded),
        (&[".ssh"], PathClass::Layer1Excluded),
        (&[".ssh", "id_ed25519"], PathClass::Layer1Excluded),
        (&[".cargo", "credentials.toml"], PathClass::Layer1Excluded),
        (&["Documents", "personal"], PathClass::Layer1Excluded),
        (
            &["Documents", "personal", "tax.pdf"],
            PathClass::Layer1Excluded,
        ),
        (&["Documents", ".env"], PathClass::Layer1Excluded),
    ];

    for &(segments, expected) in cases {
        let rel: Vec<String> = segments.iter().map(|s| (*s).to_string()).collect();
        assert_eq!(
            policy.classify_path(&rel),
            expected,
            "classify_path mismatch for {segments:?}"
        );
        if let Some((child, parent)) = rel.split_last() {
            assert_eq!(
                policy.classify_child(parent, child),
                expected,
                "classify_child mismatch for {segments:?}"
            );
        }
    }

    assert!(policy.is_strict_allowlist_ancestor(&["Documents".into()]));
    assert!(!policy.is_strict_allowlist_ancestor(&[]));
    assert!(!policy.is_strict_allowlist_ancestor(&["Projects".into()]));
    assert!(!policy.is_strict_allowlist_ancestor(&["Documents".into(), "work".into()]));
    assert!(!policy.is_strict_allowlist_ancestor(&["Downloads".into()]));
}

#[test]
fn empty_read_allowed_subpaths_preserves_unrestricted_behavior() {
    let dir = tempfile::tempdir().unwrap();
    let base = HostDirPolicy::for_host_mount(dir.path(), &[dir.path().join(".ssh")], &[".git"]);
    let with_empty = base.clone().with_read_allowed_subpaths(Vec::new());
    assert_eq!(base, with_empty);
    assert_eq!(
        with_empty.classify_path(&["Downloads".into(), "file.txt".into()]),
        PathClass::Normal
    );
    assert_eq!(
        with_empty.classify_path(&[".ssh".into(), "id_ed25519".into()]),
        PathClass::Layer1Excluded
    );
}

#[test]
fn layer1_denylist_outranks_allowlist_even_on_strict_ancestor() {
    let dir = tempfile::tempdir().unwrap();
    let policy = HostDirPolicy::for_host_mount(dir.path(), &[dir.path().join(".ssh")], &[])
        .with_read_allowed_subpaths(vec![vec![".ssh".into(), "public".into()]]);

    assert_eq!(
        policy.classify_path(&[".ssh".into()]),
        PathClass::Layer1Excluded
    );
    assert_eq!(
        policy.classify_path(&[".ssh".into(), "public".into()]),
        PathClass::Layer1Excluded
    );
    assert_eq!(
        policy.classify_child(&[], ".ssh"),
        PathClass::Layer1Excluded
    );
}

#[tokio::test]
async fn hostdirfs_enforces_read_allowed_subpaths_across_readdir_walk_open_read_stat() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::create_dir_all(root.join("Projects/alan")).unwrap();
    std::fs::write(root.join("Projects/alan/README.md"), "hello alan\n").unwrap();
    std::fs::write(root.join("Projects/alan/.env"), "API_KEY=secret\n").unwrap();
    std::fs::write(root.join("Projects/alan/signing.key"), "PRIVATE\n").unwrap();
    std::fs::create_dir_all(root.join("Projects/denied-sub")).unwrap();
    std::fs::write(root.join("Projects/denied-sub/nope.txt"), "DENIED\n").unwrap();

    std::fs::create_dir_all(root.join("Documents/work")).unwrap();
    std::fs::write(root.join("Documents/work/spec.md"), "work spec\n").unwrap();
    std::fs::create_dir_all(root.join("Documents/private")).unwrap();
    std::fs::write(root.join("Documents/private/diary.md"), "private\n").unwrap();

    std::fs::create_dir_all(root.join("Downloads")).unwrap();
    std::fs::write(root.join("Downloads/leak.txt"), "should not see\n").unwrap();
    std::fs::write(root.join("secret.txt"), "top-level secret\n").unwrap();
    std::fs::create_dir_all(root.join(".ssh")).unwrap();
    std::fs::write(root.join(".ssh/id_ed25519"), "ssh key\n").unwrap();

    let policy = HostDirPolicy::for_host_mount(
        root,
        &[root.join(".ssh"), root.join("Projects/denied-sub")],
        &[".git"],
    )
    .with_read_allowed_subpaths(vec![
        vec!["Projects".into()],
        vec!["Documents".into(), "work".into()],
        vec!["Notes".into()], // missing directory is tolerated cleanly
    ]);
    let fs = HostDirFs::new(root, HostDirAccess::ReadOnly)
        .unwrap()
        .with_policy(policy);

    // 1. Root readdir exposes ONLY existing allowlisted roots / strict ancestors.
    fs.walk(Fid::ROOT, Fid::new(1), &[]).await.unwrap();
    fs.open(Fid::new(1), OpenMode::Read).await.unwrap();
    let root_listing = String::from_utf8(fs.read(Fid::new(1), 0, 4096).await.unwrap()).unwrap();
    let root_entries: Vec<&str> = root_listing.lines().collect();
    assert_eq!(root_entries, vec!["Documents", "Projects"]);
    fs.clunk(Fid::new(1)).await.unwrap();

    // 2. Strict ancestor `Documents` readdir exposes ONLY `work`, never `private`.
    fs.walk(Fid::ROOT, Fid::new(2), &["Documents".into()])
        .await
        .unwrap();
    fs.open(Fid::new(2), OpenMode::Read).await.unwrap();
    let docs_listing = String::from_utf8(fs.read(Fid::new(2), 0, 4096).await.unwrap()).unwrap();
    assert_eq!(docs_listing, "work");
    fs.clunk(Fid::new(2)).await.unwrap();

    // 3. Allowed files read cleanly across both direct and nested allowlist entries.
    fs.walk(
        Fid::ROOT,
        Fid::new(3),
        &["Projects".into(), "alan".into(), "README.md".into()],
    )
    .await
    .unwrap();
    fs.open(Fid::new(3), OpenMode::Read).await.unwrap();
    assert_eq!(
        fs.read(Fid::new(3), 0, 1024).await.unwrap(),
        b"hello alan\n"
    );
    fs.clunk(Fid::new(3)).await.unwrap();

    fs.walk(
        Fid::ROOT,
        Fid::new(4),
        &["Documents".into(), "work".into(), "spec.md".into()],
    )
    .await
    .unwrap();
    fs.open(Fid::new(4), OpenMode::Read).await.unwrap();
    assert_eq!(fs.read(Fid::new(4), 0, 1024).await.unwrap(), b"work spec\n");
    fs.clunk(Fid::new(4)).await.unwrap();

    // 4. Layer 2 redaction (.env, *.key) remains enforced inside allowlisted subtrees.
    for redacted_filename in [".env", "signing.key"] {
        fs.walk(
            Fid::ROOT,
            Fid::new(5),
            &["Projects".into(), "alan".into(), redacted_filename.into()],
        )
        .await
        .unwrap();
        assert_eq!(
            fs.open(Fid::new(5), OpenMode::Read).await,
            Err(ErrorCode::SecretRedacted),
            "{redacted_filename} inside allowlisted subtree must stay SecretRedacted"
        );
        fs.clunk(Fid::new(5)).await.unwrap();
    }

    // 5. Layer 1 exclusions inside allowlisted subtrees and non-allowlisted siblings fail closed.
    for denied in [
        vec!["Downloads".into()],
        vec!["Downloads".into(), "leak.txt".into()],
        vec!["secret.txt".into()],
        vec![".ssh".into()],
        vec![".ssh".into(), "id_ed25519".into()],
        vec!["Documents".into(), "private".into()],
        vec!["Documents".into(), "private".into(), "diary.md".into()],
        vec!["Projects".into(), "denied-sub".into()],
        vec!["Projects".into(), "denied-sub".into(), "nope.txt".into()],
    ] {
        assert_eq!(
            fs.walk(Fid::ROOT, Fid::new(6), &denied).await,
            Err(ErrorCode::NoAccess),
            "{denied:?} must fail closed on walk with NoAccess"
        );
    }

    // 6. Non-allowlisted paths cannot be escalated via single-use secret read overrides.
    assert_eq!(
        fs.grant_single_use_secret_read(&["Downloads".into(), "leak.txt".into()]),
        Err(ErrorCode::NoAccess)
    );
    assert_eq!(
        fs.grant_single_use_secret_read(&["Documents".into(), ".env".into()]),
        Err(ErrorCode::NoAccess)
    );
}

#[tokio::test]
async fn hostdirfs_blocks_opening_regular_file_at_strict_allowlist_ancestor() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    // Masquerade a regular file at a strict-ancestor path (`Documents` when `Documents/work` is allowlisted).
    std::fs::write(root.join("Documents"), "secret masquerading file\n").unwrap();

    let policy = HostDirPolicy::for_host_mount(root, &[], &[])
        .with_read_allowed_subpaths(vec![vec!["Documents".into(), "work".into()]]);
    let fs = HostDirFs::new(root, HostDirAccess::ReadOnly)
        .unwrap()
        .with_policy(policy);

    fs.walk(Fid::ROOT, Fid::new(1), &["Documents".into()])
        .await
        .unwrap();
    assert_eq!(
        fs.open(Fid::new(1), OpenMode::Read).await,
        Err(ErrorCode::NoAccess)
    );
    fs.clunk(Fid::new(1)).await.unwrap();
}

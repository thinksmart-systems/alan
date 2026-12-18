#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        reason = "corpus replay integration test fails fast on fixture IO or boundary violation"
    )
)]

use std::fs;
use std::path::PathBuf;

use alan_ap::{Fid, FileServer};
use alan_hostfs::{HostDirAccess, HostDirFs, HostDirPolicy};

#[tokio::test]
async fn replay_hostfs_path_fuzz_seed_corpus() {
    let corpus_dir =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus/hostfs_path");
    let mut entries: Vec<PathBuf> = fs::read_dir(&corpus_dir)
        .expect("read fuzz/corpus/hostfs_path directory")
        .map(|entry| entry.expect("read corpus entry").path())
        .filter(|path| path.is_file())
        .collect();
    entries.sort();

    assert!(
        entries.len() >= 6,
        "expected at least 6 hostfs_path fuzz seeds, found {}",
        entries.len()
    );

    let root_dir = tempfile::TempDir::new().expect("create tempdir for hostfs corpus replay");
    let root = root_dir.path();
    fs::write(root.join("hello.txt"), b"ok").expect("create hello.txt fixture");
    fs::create_dir_all(root.join("src")).expect("create src fixture dir");
    fs::write(root.join("src/main.rs"), b"fn main() {}\n").expect("create src/main.rs fixture");
    fs::create_dir_all(root.join(".git")).expect("create .git fixture dir");
    fs::write(root.join(".git/config"), b"[core]\n").expect("create .git/config fixture");

    let mut valid_walks = 0usize;
    let mut rejected_forbidden = 0usize;
    let mut non_utf8_seeds = 0usize;

    for (idx, path) in entries.iter().enumerate() {
        let data = fs::read(path).expect("read seed bytes");
        let Ok(text) = std::str::from_utf8(&data) else {
            non_utf8_seeds += 1;
            continue;
        };

        let segments: Vec<String> = text.split('\n').map(str::to_string).collect();
        if segments.len() > 32 {
            continue;
        }

        let deny_path = root.join(PathBuf::from(".env"));
        let policy = HostDirPolicy::for_host_mount(root, &[deny_path], &[".git", ".env"]);
        let fs_server = HostDirFs::new(root, HostDirAccess::ReadOnly)
            .expect("create HostDirFs")
            .with_policy(policy);

        let has_forbidden_segment = segments
            .iter()
            .any(|s| s.is_empty() || s == "." || s == ".." || s.contains('/') || s.contains('\0'));

        let fid = Fid::new((idx as u64) + 1);
        let result = fs_server.walk(Fid::ROOT, fid, &segments).await;
        if has_forbidden_segment {
            assert!(
                result.is_err(),
                "HostDirFs::walk accepted forbidden path segments from {}: {segments:?}",
                path.display()
            );
            rejected_forbidden += 1;
        } else if result.is_ok() {
            valid_walks += 1;
            let _ = fs_server.clunk(fid).await;
        }
    }

    assert!(
        valid_walks >= 2,
        "expected at least 2 valid walk seeds to succeed, got {valid_walks}"
    );
    assert!(
        rejected_forbidden >= 4,
        "expected at least 4 forbidden-segment seeds to be rejected, got {rejected_forbidden}"
    );
    assert!(
        non_utf8_seeds >= 1,
        "expected at least 1 non-UTF-8 seed in hostfs_path corpus"
    );
}

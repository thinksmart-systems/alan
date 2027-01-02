use super::*;
use std::os::unix::fs::{PermissionsExt, symlink};

#[tokio::test]
async fn distinct_files_and_link_entries_have_distinct_paths() {
    let temp = tempfile::tempdir().unwrap();
    for name in ["a", "b"] {
        std::fs::write(temp.path().join(name), b"same").unwrap();
        symlink("a", temp.path().join(format!("link-{name}"))).unwrap();
    }
    let fs = HostDirFs::new(temp.path(), HostDirAccess::ReadWrite).unwrap();
    let mut paths = std::collections::HashSet::new();
    for name in ["a", "b", "link-a", "link-b"] {
        let qid = fs
            .walk(Fid::ROOT, Fid::new(1), &[name.into()])
            .await
            .unwrap();
        assert!(paths.insert(qid.path), "duplicate identity for {name}");
        if name == "a" {
            fs.open(Fid::new(1), OpenMode::Read).await.unwrap();
            assert_eq!(fs.read(Fid::new(1), 0, 128 * 1024).await.unwrap(), b"same");
        }
        fs.clunk(Fid::new(1)).await.unwrap();
    }
}

#[test]
fn valid_subseconds_change_version_and_invalid_timestamps_are_unknown() {
    let temp = tempfile::tempdir().unwrap();
    let root = open_root_dir(temp.path()).unwrap();
    std::fs::write(temp.path().join("item"), []).unwrap();
    let mut stat = entry_stat_at(root.as_raw_fd(), "item").unwrap();
    stat.st_mtime = 10;
    for nanos in [0, 999_999_999, 1_000_000_000, 1_000_000_001] {
        stat.st_mtime_nsec = nanos;
        let expected = if nanos < 1_000_000_000 {
            qid::version(Duration::new(10, nanos as u32))
        } else {
            0
        };
        assert_eq!(qid::from_stat(&stat).unwrap().version, expected);
    }
}

#[test]
fn listing_budget_accounts_for_name_bytes_and_separators() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("alpha"), []).unwrap();
    std::fs::write(tmp.path().join("beta"), []).unwrap();
    let list = |limit| {
        directory_listing(
            open_root_dir(tmp.path()).unwrap(),
            &[],
            &HostDirPolicy::default(),
            limit,
        )
    };
    let required = 2 * size_of::<String>() + b"alpha\nbeta\n".len();
    assert_eq!(list(required).unwrap(), b"alpha\nbeta");
    assert_eq!(list(required - 1), Err(ErrorCode::BadRequest));
}

#[test]
fn staged_file_preserves_permissions_and_rejects_a_mode_change() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("script");
    std::fs::write(&path, b"old").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o750)).unwrap();
    let root = open_root_dir(tmp.path()).unwrap();
    let stage = |data: &[u8]| {
        replace::StagedFile::prepare(
            &root,
            vec!["script".into()],
            HostFileIdentity::from_metadata(&path.metadata().unwrap()),
            data.to_vec(),
        )
        .unwrap()
    };
    stage(b"first").publish(&root).unwrap();
    assert_eq!(
        path.metadata().unwrap().permissions().mode() & 0o7777,
        0o750
    );
    let next = stage(b"second");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(next.publish(&root), Err(ErrorCode::NoAccess));
    assert_eq!(std::fs::read(&path).unwrap(), b"first");
    assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 1);
}

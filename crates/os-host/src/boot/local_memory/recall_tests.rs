//! Exercise the same domain tree used by Root, independent Processes and Local Entry.
use super::*;
use alan_agent_protocol::MemorySearchHit;
use alan_shell::Shell;
use std::fs;

#[tokio::test]
async fn recall_is_a_read_only_sibling_of_writable_documents() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let store = crate::SystemStorePaths::from_root(tmp.path())?;
    let (transport, dir) = crate::boot::open_memory_store(&store, &MemoryDomain::Personal)?;
    let shell = Shell::new(transport);
    fs::write(dir.join("USER.md"), "original")?;
    fs::create_dir(dir.join("recall"))?;
    fs::write(dir.join("recall/hidden.md"), "hiddenkeyword")?;
    assert!(shell.ls("/").await?.contains(&"recall".to_owned()));
    assert_eq!(shell.ls("/recall").await?, Vec::<String>::new());
    shell.write("/USER.md", b"visiblekeyword").await?;
    assert_eq!(shell.cat("/USER.md").await?, b"visiblekeyword");
    assert_eq!(shell.cat("/recall/hiddenkeyword").await?, b"[]");
    assert_eq!(fs::read(dir.join("recall/hidden.md"))?, b"hiddenkeyword");
    let query = "/recall/visiblekeyword";
    assert_eq!(
        shell.write(query, b"forbidden").await,
        Err(ErrorCode::NoAccess)
    );
    assert_eq!(
        shell.write_exclusive(query, b"forbidden").await,
        Err(ErrorCode::NoAccess)
    );
    let bytes = shell
        .read_range_bounded(
            query,
            0,
            None,
            MemorySearchHit::MAX_BYTES,
            std::time::Duration::from_secs(3),
        )
        .await?;
    let hits = MemorySearchHit::decode(&bytes).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].domain, "personal");
    assert_eq!(hits[0].relative_path, "USER.md");
    for invalid in [".", "..", "x\n", &"x".repeat(1025)] {
        assert!(shell.cat(&format!("/recall/{invalid}")).await.is_err());
    }
    Ok(())
}

#[tokio::test]
async fn recall_pins_one_result_and_revokes_every_open_view_after_replacement() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("stores");
    let dir = root.join("project/demo");
    fs::create_dir_all(&dir)?;
    let note = dir.join("same.md");
    fs::write(
        &note,
        format!("项目 release {} sk-ant-secret1234567890", dir.display()),
    )?;
    let fs = build_multi_domain_memory_fs(&root)?;
    let shell = Shell::new(InProcessTransport::new(fs.clone()));
    let path = "/recall/项目 release";
    let expected = shell.cat(path).await?;
    let hits = MemorySearchHit::decode(&expected).unwrap();
    assert_eq!(hits.len(), 1);
    assert!(!hits[0].snippet.contains(root.to_string_lossy().as_ref()));
    assert!(!hits[0].snippet.contains("sk-ant-secret"));
    let mut page = shell.tail(path).await?;
    let mut first = page.read(8).await?;
    fs::write(&note, "replaced contents")?;
    first.extend(page.read(4096).await?);
    assert_eq!(first, expected);
    page.close().await?;
    assert_eq!(shell.cat(path).await?, b"[]");

    fs::write(&note, "项目 release")?;
    let mut aggregate = shell.tail(path).await?;
    let mut scoped = shell.tail("/project:demo/recall/项目 release").await?;
    for view in [&mut aggregate, &mut scoped] {
        assert_eq!(view.read(1).await?, b"[");
    }
    fs::rename(&dir, tmp.path().join("old"))?;
    fs::create_dir(&dir)?;
    for view in [&mut aggregate, &mut scoped] {
        assert_eq!(view.read(8).await, Err(ErrorCode::NoAccess));
    }
    aggregate.close().await?;
    scoped.close().await?;
    assert_eq!(shell.cat(path).await?, b"[]");
    Ok(())
}

#[tokio::test]
async fn aggregate_ranks_by_identity_at_equal_score_and_recency_with_a_hard_limit() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let when = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    for domain in ["personal", "default"] {
        let dir = root.join(domain);
        fs::create_dir_all(&dir)?;
        for i in 0..30 {
            let path = dir.join(format!("n{i:02}.md"));
            fs::write(&path, "keyword")?;
            fs::File::open(path)?.set_modified(when)?;
        }
    }
    let shell = Shell::new(InProcessTransport::new(build_multi_domain_memory_fs(root)?));
    let bytes = shell.cat("/recall/keyword").await?;
    assert_eq!(bytes, shell.cat("/recall/keyword").await?);
    let hits = MemorySearchHit::decode(&bytes).unwrap();
    assert_eq!(hits.len(), MemorySearchHit::MAX_HITS);
    assert_eq!(hits[0].domain, "personal");
    assert_eq!(hits[0].relative_path, "n29.md");
    assert_eq!(hits[30].domain, "default");
    Ok(())
}

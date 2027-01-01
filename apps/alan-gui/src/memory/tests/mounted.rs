use super::*;
use crate::client::Session;
use crate::memory::{MemoryIntent, MemoryOp, MemoryUpdate, ap_client::handle_intent};
use crate::worker::Update;
use alan_ap::{
    ImportedFileServer, Request, read_tagged_request_frame, write_tagged_response_frame,
};
use anyhow::{Context, Result, ensure};
use tokio::io::BufReader;

#[tokio::test]
async fn empty_recall_walks_only_the_mount_and_query_file() -> Result<()> {
    let fs = Arc::new(MemFs::writable());
    create_tree(
        &fs,
        &[
            (0, 10, "mnt", FileKind::Dir),
            (10, 11, "mem", FileKind::Dir),
            (11, 12, "personal", FileKind::Dir),
            (12, 13, "USER.md", FileKind::File),
            (11, 14, "recall", FileKind::Dir),
            (14, 15, "项目 build", FileKind::File),
        ],
    )
    .await;
    let backend = InProcessTransport::new(fs);
    let fixture = Shell::new(backend.clone());
    fixture
        .write("/mnt/mem/personal/USER.md", "项目 build".as_bytes())
        .await?;
    fixture.write("/mnt/mem/recall/项目 build", b"[]").await?;
    let (client, server) = tokio::io::duplex(4096);
    let (reader, writer) = tokio::io::split(server);
    let monitor = tokio::spawn(async move {
        let mut reader = BufReader::new(reader);
        let mut writer = writer;
        let mut walks = Vec::new();
        while let Some((tag, request)) = read_tagged_request_frame(&mut reader).await.unwrap() {
            if let Request::Walk { names, .. } = &request {
                walks.push(names.join("/"));
            }
            let reply = backend.call(request).await;
            write_tagged_response_frame(&mut writer, tag, &reply)
                .await
                .unwrap();
        }
        walks
    });
    let (reader, writer) = tokio::io::split(client);
    let imported = ImportedFileServer::new(BufReader::new(reader), writer);
    let session = Session {
        shell: Shell::new(InProcessTransport::new(Arc::new(imported))),
        boot_id: "fixture".into(),
        runtime_dir: Default::default(),
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    handle_intent(
        &session,
        MemoryIntent {
            key: session.boot_id.clone(),
            op: MemoryOp::Refresh {
                request_seq: 1,
                domain: "all".into(),
                mount_domain: "default".into(),
                query: "项目 build".into(),
            },
        },
        &tx,
    )
    .await;
    assert!(
        matches!(rx.try_recv()?, Update::Memory(MemoryUpdate::Loaded {entries,hits,..}) if entries.is_empty() && hits.is_empty())
    );
    drop(session);
    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(3), monitor).await??,
        ["mnt/mem", "mnt/mem/recall/项目 build"]
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires ALAN_PRODUCT_CLI built from the matching Host"]
async fn mounted_memory_matches_the_cli_on_a_disposable_host() -> Result<()> {
    use std::io::BufRead;
    use std::process::{Command, Stdio};
    let cli = std::env::var("ALAN_PRODUCT_CLI")?;
    let tmp = tempfile::tempdir_in("/tmp")?;
    let home = tmp.path();
    std::fs::create_dir(home.join("runtime"))?;
    let command = || {
        let mut cmd = Command::new(&cli);
        cmd.current_dir(home)
            .env_clear()
            .env("HOME", home)
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("XDG_DATA_HOME", home.join("data"))
            .env("XDG_RUNTIME_DIR", home.join("runtime"))
            .env("TMPDIR", home)
            .env("ALAN_NO_UPDATE_CHECK", "1");
        cmd
    };
    let run = |args: &[&str]| -> Result<Vec<u8>> {
        let output = command().args(args).output()?;
        ensure!(output.status.success(), "{args:?}: {output:?}");
        Ok(output.stdout)
    };
    let provider = std::net::TcpListener::bind("127.0.0.1:0")?;
    run(&[
        "account",
        "add",
        "custom",
        "--protocol",
        "openai_chat",
        "--base-url",
        &format!("http://{}/v1", provider.local_addr()?),
        "--model",
        "test",
        "--no-auth",
        "--default",
    ])?;
    for domain in ["personal", "default"] {
        run(&[
            "memory",
            "edit",
            "same.md",
            "--domain",
            domain,
            "--content",
            &format!("项目 build \"{domain}\""),
        ])?;
    }
    let mut host = command()
        .args(["host", "serve", "--no-auto-mount"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut line = String::new();
    std::io::BufReader::new(host.stdout.take().context("host output")?).read_line(&mut line)?;
    let ready: serde_json::Value = serde_json::from_str(&line)?;
    let runtime = std::path::Path::new(ready["runtime_dir"].as_str().context("runtime")?);
    ensure!(runtime.canonicalize()?.starts_with(home.canonicalize()?));
    let candidate =
        crate::discovery::inspect_live(runtime).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let session = crate::client::attach(&candidate).await?;
    assert_eq!(session.boot_id, ready["boot_id"]);
    let root = resolve_memory_root(&session.shell)
        .await
        .context("missing operator projection")?;
    for domain in ["personal", "all"] {
        let query = "项目 build";
        let report: serde_json::Value = serde_json::from_slice(&run(&[
            "memory", "list", "--domain", domain, "--query", query, "--json",
        ])?)?;
        let expected: Vec<alan_agent_protocol::MemorySearchHit> =
            serde_json::from_value(report["hits"].clone())?;
        let hits = search_memory(&session.shell, &root, domain, query).await?;
        assert_eq!(hits, expected);
        assert_eq!(hits.len(), if domain == "all" { 2 } else { 1 });
        for hit in hits {
            let doc =
                read_memory_document(&session.shell, &root, &hit.domain, &hit.relative_path, None)
                    .await?;
            assert!(doc.content.contains(&hit.domain));
        }
    }
    drop(session);
    drop(host.stdin.take());
    assert!(host.wait()?.success());
    Ok(())
}

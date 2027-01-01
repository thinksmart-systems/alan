#![cfg_attr(test, allow(clippy::unwrap_used, reason = "test fixtures fail fast"))]
//! A cached projection belongs to the attachment that observed it.

use alan_agentfs::AgentFs;
use alan_ap::{ErrorCode, Fid, FileServer, ImportedFileServer, OpenMode, export_file_server};
use std::sync::Arc;
use tokio::io::{BufReader, duplex, split};

#[tokio::test]
async fn history_stats_and_finite_reads_compete_for_the_same_attachment_budget() {
    const PAGE: usize = 8 << 20;
    let fs = Arc::new(AgentFs::new());
    fs.bind_session_history(|catalog| Ok(if catalog { vec![0; PAGE] } else { vec![] }))
        .unwrap();
    fs.bind_continuity(|| serde_json::Value::Null).await;
    let (client, server) = duplex(4096);
    let (reader, writer) = split(server);
    let task = tokio::spawn(export_file_server(fs, BufReader::new(reader), writer));
    let (reader, writer) = split(client);
    let remote = ImportedFileServer::new(BufReader::new(reader), writer);

    // The stat for each open history fid freezes a snapshot. At the real
    // 128 MiB limit, reading another page needs no additional credit.
    let path = ["machine".into(), "ui".into(), "history".into()];
    for n in 1..=17 {
        let fid = Fid::new(n);
        remote.walk(Fid::ROOT, fid, &path).await.unwrap();
        remote.open(fid, OpenMode::Read).await.unwrap();
        if n <= 16 {
            assert_eq!(remote.stat(fid).await.unwrap().length, PAGE as u64);
        }
    }
    let extra = Fid::new(17);
    assert_eq!(remote.stat(extra).await, Err(ErrorCode::RateLimited));
    assert_eq!(remote.read(Fid::new(1), 25, 1).await.unwrap(), [0]);

    let ctl = Fid::new(18);
    remote
        .walk(Fid::ROOT, ctl, &["machine".into(), "ctl".into()])
        .await
        .unwrap();
    remote.open(ctl, OpenMode::Read).await.unwrap();
    assert_eq!(remote.read(ctl, 0, 1).await, Err(ErrorCode::RateLimited));
    remote.discard(Fid::new(1)).await.unwrap();
    assert_eq!(remote.read(ctl, 0, 1).await.unwrap().len(), 1);
    assert_eq!(remote.stat(extra).await, Err(ErrorCode::RateLimited));
    remote.clunk(ctl).await.unwrap();
    assert_eq!(remote.stat(extra).await.unwrap().length, PAGE as u64);
    drop(remote);
    task.await.unwrap().unwrap();
}

use super::*;
use crate::macos_nfs_reification::ap_bridge::{
    ApSnapshotReader, NFS3ERR_FBIG, NFS3ERR_IO, NFS3ERR_JUKEBOX, NFS3ERR_SERVERFAULT,
};
use tokio::io::AsyncWriteExt;

#[tokio::test]
async fn directory_metadata_does_not_open_and_dynamic_files_need_true_eof() {
    let fs = Arc::new(DynamicTestFs::new().await);
    let reader = ApSnapshotReader::new(
        fs.clone(),
        NfsServerConfig {
            max_snapshot_bytes: fs.status_text.len(),
            max_dir_listing_bytes: 3,
            snapshot_read_timeout: Duration::from_millis(20),
            ..Default::default()
        },
    );
    assert!(reader.walk_and_stat(&["not-found".into()]).await.is_err());
    assert_eq!(reader.walk_and_stat(&[]).await.unwrap().1, 0);
    assert_eq!(fs.dir_opens.load(Ordering::SeqCst), 0);
    assert_eq!(fs.clunks.load(Ordering::SeqCst), 1);
    assert_eq!(fs.discards.load(Ordering::SeqCst), 0);
    assert_eq!(reader.read_dir_names(&[]).await.unwrap_err(), NFS3ERR_FBIG);
    assert_eq!(fs.discards.load(Ordering::SeqCst), 1);
    assert_eq!(
        reader.walk_and_stat(&["events".into()]).await.unwrap_err(),
        NFS3ERR_FBIG
    );
    let (_, size, data, eof) = reader
        .read_file_slice(&["status".into()], 6, 7)
        .await
        .unwrap();
    assert_eq!(size as usize, fs.status_text.len());
    assert_eq!(data, b"healthy");
    assert!(!eof);
    let (_, end, data, eof) = reader
        .read_file_slice(&["status".into()], u64::MAX, 7)
        .await
        .unwrap();
    assert_eq!(end, size);
    assert!(data.is_empty() && eof);
    for (name, code) in [
        ("denied", NFS3ERR_ACCES),
        ("blocked", NFS3ERR_JUKEBOX),
        ("oversized", NFS3ERR_IO),
        ("short", NFS3ERR_IO),
    ] {
        assert_eq!(
            reader
                .read_file_slice(&[name.into()], 0, 100)
                .await
                .unwrap_err(),
            code
        );
    }
    let tiny = ApSnapshotReader::new(
        fs.clone(),
        NfsServerConfig {
            max_snapshot_bytes: 4,
            ..Default::default()
        },
    );
    assert_eq!(
        tiny.walk_and_stat(&["status".into()]).await.unwrap_err(),
        NFS3ERR_FBIG
    );
    assert_eq!(
        tiny.read_file_slice(&["status".into()], 100, 2)
            .await
            .unwrap_err(),
        NFS3ERR_FBIG
    );
    let (_, size, data, eof) = tiny
        .read_file_slice(&["hello.txt".into()], 0, 8)
        .await
        .unwrap();
    assert!(size > 8 && !eof);
    assert_eq!(data, b"hello al");
    assert_eq!(fs.fids.lock().await.len(), 1);
}

#[tokio::test]
async fn cancelling_an_already_submitted_close_never_sends_a_second_release() {
    let mut fs = DynamicTestFs::new().await;
    fs.hold_clunk = Some(tokio::sync::Notify::new());
    let fs = Arc::new(fs);
    let reader = ApSnapshotReader::new(fs.clone(), Default::default());
    tokio::time::timeout(Duration::from_secs(1), async {
        let operation = tokio::spawn(async move { reader.walk_and_stat(&[]).await });
        while fs.clunks.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        operation.abort();
        assert!(operation.await.unwrap_err().is_cancelled());
        fs.hold_clunk.as_ref().unwrap().notify_one();
        while fs.fids.lock().await.len() > 1 {
            tokio::task::yield_now().await;
        }
        assert_eq!(fs.clunks.load(Ordering::SeqCst), 1);
        assert_eq!(fs.discards.load(Ordering::SeqCst), 0);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn inode_budget_never_turns_a_partial_listing_into_eof() {
    let service = NfsService::new(
        Arc::new(DynamicTestFs::new().await),
        NfsServerConfig {
            max_inodes: 2,
            ..Default::default()
        },
    );
    let mut args = XdrWriter::new();
    args.write_opaque(&service.root_fh()).unwrap();
    args.write_u64(0).unwrap();
    args.write_fixed_opaque(&[0; 8]).unwrap();
    args.write_u32(4096).unwrap();
    let reply = call_nfs(&service, 1, NfsProc::Readdir, args.as_slice()).await;
    assert_eq!(
        parse_accepted_reply(&reply, 1).read_u32().unwrap(),
        NFS3ERR_SERVERFAULT
    );
}

fn lookup_call(service: &NfsService, name: &str, xid: u32) -> Vec<u8> {
    let mut args = XdrWriter::new();
    args.write_opaque(&service.root_fh()).unwrap();
    args.write_string(name).unwrap();
    encode_rpc_call(
        xid,
        NFS_PROGRAM,
        NFS_VERSION,
        NfsProc::Lookup as u32,
        &owner_auth(),
        args.as_slice(),
    )
    .unwrap()
}

#[tokio::test]
async fn long_connection_keeps_fragmented_records_and_discards_even_at_shutdown() {
    let fs = Arc::new(DynamicTestFs::new().await);
    let service = Arc::new(NfsService::new(
        fs.clone(),
        NfsServerConfig {
            max_concurrent_rpcs_per_conn: 2,
            snapshot_read_timeout: Duration::from_secs(30),
            ..Default::default()
        },
    ));
    let (mut client, server) = tokio::io::duplex(4096);
    let (read, write) = tokio::io::split(server);
    let (stop, rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(serve_rpc_stream(read, write, service.clone(), rx));
    tokio::time::timeout(Duration::from_secs(5), async {
        for i in 1..=128 {
            let first = lookup_call(&service, "status", i * 2);
            let second = lookup_call(&service, "hello.txt", i * 2 + 1);
            write_rpc_record(&mut client, &first).await.unwrap();
            client.write_u32(7).await.unwrap();
            client.write_all(&second[..7]).await.unwrap();
            client.write_all(&[0x80, 0]).await.unwrap();
            let reply = read_rpc_record(&mut client).await.unwrap().unwrap();
            assert_eq!(
                parse_accepted_reply(&reply, i * 2).read_u32().unwrap(),
                NFS3_OK
            );
            client.write_u16((second.len() - 7) as u16).await.unwrap();
            client.write_all(&second[7..]).await.unwrap();
            let reply = read_rpc_record(&mut client).await.unwrap().unwrap();
            assert_eq!(
                parse_accepted_reply(&reply, i * 2 + 1).read_u32().unwrap(),
                NFS3_OK
            );
            assert_eq!(fs.fids.lock().await.len(), 1);
        }
        assert_eq!(Arc::strong_count(&service), 2);
        assert_eq!(fs.discards.load(Ordering::SeqCst), 0);
        for xid in 0..2 {
            let blocked = lookup_call(&service, "blocked", xid);
            write_rpc_record(&mut client, &blocked).await.unwrap();
        }
        while fs.fids.lock().await.len() != 3 {
            tokio::task::yield_now().await;
        }
        stop.send(true).unwrap();
        task.await.unwrap();
        while fs.fids.lock().await.len() > 1 {
            tokio::task::yield_now().await;
        }
        assert_eq!(Arc::strong_count(&service), 1);
        assert_eq!(fs.discards.load(Ordering::SeqCst), 2);
        assert!(read_rpc_record(&mut client).await.unwrap().is_none());
    })
    .await
    .expect("bounded RPC shutdown must preempt stalled reads");
}

#[tokio::test]
async fn partial_markers_are_io_errors_and_blocked_writers_stop() {
    for data in [&[0x80u8][..], &[0, 0, 0, 0][..]] {
        assert!(matches!(
            read_rpc_record(&mut &data[..]).await,
            Err(RpcError::Io(_))
        ));
    }
    let service = Arc::new(NfsService::new(
        Arc::new(DynamicTestFs::new().await),
        Default::default(),
    ));
    let (mut client, server) = tokio::io::duplex(8);
    let (read, write) = tokio::io::split(server);
    let (stop, rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(serve_rpc_stream(read, write, service.clone(), rx));
    write_rpc_record(&mut client, &lookup_call(&service, "status", 1))
        .await
        .unwrap();
    tokio::task::yield_now().await;
    stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(1), task)
        .await
        .unwrap()
        .unwrap();
}

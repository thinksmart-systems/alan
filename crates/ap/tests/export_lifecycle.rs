//! One wire session owns its reservations even when a reply is lost.
use alan_ap::{
    ErrorCode, Fid, FileKind, FileServer, ImportedFileServer, Offset, OpenMode, Qid, Request, Stat,
    WireError, export_file_server, read_response_frame, write_request_frame,
};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, Notify};
use tokio::time::timeout;

#[derive(Default)]
struct Owner {
    staged: Mutex<std::collections::HashMap<Fid, Vec<u8>>>,
    commits: Mutex<Vec<Vec<u8>>>,
    abandoned: Mutex<Vec<Vec<u8>>>,
    submitted: Notify,
    proceed: Notify,
    finished: Notify,
}

#[async_trait::async_trait]
impl FileServer for Owner {
    async fn walk(&self, _: Fid, newfid: Fid, _: &[String]) -> Result<Qid, ErrorCode> {
        assert_ne!(newfid, Fid::ROOT);
        assert!(self.staged.lock().await.insert(newfid, vec![]).is_none());
        Ok(Qid {
            kind: FileKind::File,
            version: 0,
            path: 1,
        })
    }
    async fn open(&self, fid: Fid, _: OpenMode) -> Result<Qid, ErrorCode> {
        assert!(self.staged.lock().await.contains_key(&fid));
        Ok(Qid {
            kind: FileKind::File,
            version: 0,
            path: 1,
        })
    }
    async fn write(&self, fid: Fid, _: Offset, data: &[u8]) -> Result<u32, ErrorCode> {
        self.staged
            .lock()
            .await
            .get_mut(&fid)
            .ok_or(ErrorCode::NotFound)?
            .extend(data);
        Ok(data.len() as u32)
    }
    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.submitted.notify_one();
        self.proceed.notified().await;
        let data = self
            .staged
            .lock()
            .await
            .remove(&fid)
            .ok_or(ErrorCode::NotFound)?;
        self.commits.lock().await.push(data);
        self.finished.notify_one();
        Ok(())
    }
    async fn discard(&self, fid: Fid) -> Result<(), ErrorCode> {
        let data = self
            .staged
            .lock()
            .await
            .remove(&fid)
            .ok_or(ErrorCode::NotFound)?;
        self.abandoned.lock().await.push(data);
        self.finished.notify_one();
        Ok(())
    }
    async fn read(&self, _: Fid, _: Offset, _: u32) -> Result<Vec<u8>, ErrorCode> {
        Err(ErrorCode::NoAccess)
    }
    async fn stat(&self, _: Fid) -> Result<Stat, ErrorCode> {
        Err(ErrorCode::Unsupported)
    }
    async fn create(&self, _: Fid, _: Fid, _: &str, _: FileKind) -> Result<Qid, ErrorCode> {
        Err(ErrorCode::Unsupported)
    }
    async fn remove(&self, _: Fid) -> Result<(), ErrorCode> {
        Err(ErrorCode::Unsupported)
    }
}

fn connect<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    owner: Arc<Owner>,
    (client, server): (S, S),
) -> (
    Arc<dyn FileServer>,
    tokio::task::JoinHandle<Result<(), WireError>>,
) {
    let (reader, writer) = tokio::io::split(server);
    let export = tokio::spawn(export_file_server(owner, BufReader::new(reader), writer));
    let (reader, writer) = tokio::io::split(client);
    (
        Arc::new(ImportedFileServer::new(BufReader::new(reader), writer)),
        export,
    )
}

const WIRE: Fid = Fid::new(42);
const LIMIT: Duration = Duration::from_secs(5);
async fn stage(client: &dyn FileServer, doc: &[u8]) -> Result<(), ErrorCode> {
    client.walk(Fid::ROOT, WIRE, &["submit".into()]).await?;
    client.open(WIRE, OpenMode::Write).await?;
    assert_eq!(client.write(WIRE, 0, doc).await? as usize, doc.len());
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn tcp_disconnect_and_unix_commit_with_identical_wire_ids_are_independent() {
    let owner = Arc::new(Owner::default());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tcp = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let (a, first) = connect(owner.clone(), (tcp, listener.accept().await.unwrap().0));
    let (b, second) = connect(owner.clone(), tokio::net::UnixStream::pair().unwrap());
    stage(a.as_ref(), b"{}").await.unwrap();
    stage(b.as_ref(), b"[]").await.unwrap();
    drop(a);
    timeout(LIMIT, first).await.unwrap().unwrap().unwrap();
    assert_eq!(*owner.abandoned.lock().await, [b"{}"]);
    assert_eq!(owner.staged.lock().await.len(), 1);
    owner.proceed.notify_one();
    b.clunk(WIRE).await.unwrap();
    assert_eq!(b.discard(WIRE).await, Err(ErrorCode::NotFound));
    stage(b.as_ref(), b"42").await.unwrap();
    drop(b);
    timeout(LIMIT, second).await.unwrap().unwrap().unwrap();
    assert_eq!(*owner.commits.lock().await, [b"[]"]);
    assert_eq!(*owner.abandoned.lock().await, [b"{}", b"42"]);
    assert!(owner.staged.lock().await.is_empty());
}

#[tokio::test]
async fn aborting_export_settles_a_submitted_commit_once_but_discards_otherwise() {
    for submitted in [false, true] {
        let owner = Arc::new(Owner::default());
        let (client, export) = connect(owner.clone(), tokio::io::duplex(4096));
        stage(client.as_ref(), b"{}").await.unwrap();
        let commit = if submitted {
            let job = tokio::spawn(async move { client.clunk(WIRE).await });
            timeout(LIMIT, owner.submitted.notified()).await.unwrap();
            Some(job)
        } else {
            None
        };
        export.abort();
        assert!(export.await.unwrap_err().is_cancelled());
        owner.proceed.notify_one();
        timeout(LIMIT, owner.finished.notified()).await.unwrap();
        if let Some(job) = commit {
            assert!(job.await.unwrap().is_err());
        }
        assert_eq!(owner.commits.lock().await.len(), usize::from(submitted));
        assert_eq!(owner.abandoned.lock().await.len(), usize::from(!submitted));
        assert!(owner.staged.lock().await.is_empty());
    }
}

#[tokio::test]
async fn malformed_frame_after_valid_prefix_releases_the_writer() {
    let owner = Arc::new(Owner::default());
    let (client, server) = tokio::io::duplex(4096);
    let (reader, writer) = tokio::io::split(server);
    let export = tokio::spawn(export_file_server(
        owner.clone(),
        BufReader::new(reader),
        writer,
    ));
    let (reader, mut writer) = tokio::io::split(client);
    let mut reader = BufReader::new(reader);
    for request in [
        Request::Walk {
            fid: Fid::ROOT,
            newfid: WIRE,
            names: vec!["submit".into()],
        },
        Request::Open {
            fid: WIRE,
            mode: OpenMode::Write,
        },
        Request::Write {
            fid: WIRE,
            data: b"{}".to_vec(),
            offset: 0,
        },
    ] {
        write_request_frame(&mut writer, &request).await.unwrap();
        read_response_frame(&mut reader)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
    writer.write_all(b"{\n").await.unwrap();
    assert!(timeout(LIMIT, export).await.unwrap().unwrap().is_err());
    assert_eq!(*owner.abandoned.lock().await, [b"{}"]);
    assert!(owner.commits.lock().await.is_empty());
}

#[tokio::test]
async fn cancelled_partial_frame_disconnects_even_while_a_mount_retains_the_import() {
    let owner = Arc::new(Owner::default());
    let (client, export) = connect(owner.clone(), tokio::io::duplex(16));
    stage(client.as_ref(), b"{}").await.unwrap();

    // On this single-threaded runtime one poll fills the tiny pipe but cannot
    // fit a complete frame. Cancel before the exporter can drain the prefix.
    tokio::task::yield_now().await;
    tokio::select! {
        biased;
        result = client.write(WIRE, 2, b"x") => panic!("unexpected complete frame: {result:?}"),
        () = std::future::ready(()) => {}
    }
    assert!(matches!(
        timeout(LIMIT, export).await.unwrap().unwrap(),
        Err(WireError::TruncatedFrame)
    ));
    assert_eq!(*owner.abandoned.lock().await, [b"{}"]);
    assert!(owner.commits.lock().await.is_empty());
    assert!(owner.staged.lock().await.is_empty());
    assert_eq!(client.clunk(WIRE).await, Err(ErrorCode::Io));
}

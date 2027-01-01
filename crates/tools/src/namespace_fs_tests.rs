use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use alan_agent_engine::Config;
use alan_agent_engine::tools::alan_ap::{
    ErrorCode, Fid, FileKind, FileServer, InProcessTransport, OpenMode, Qid, Stat,
};
use alan_agent_engine::tools::{Tool, ToolContext, ToolExecutionBinding};
use async_trait::async_trait;
use serde_json::json;

use super::{MAX_NAMESPACE_DIR_ENTRIES, NamespaceFs, parse_dir_names};
use crate::{GlobTool, GrepTool, ListDirTool};

#[derive(Clone)]
enum MockFid {
    Root,
    File(String),
}

/// Minimal read-only aP directory server exposing `entry_count` synthetic files
/// (`f00000` .. `f{entry_count-1:05}`), keeping the listing compact while
/// exceeding `MAX_NAMESPACE_DIR_ENTRIES`.
struct LargeDirFs {
    entry_count: usize,
    listing: Vec<u8>,
    fids: Mutex<HashMap<Fid, MockFid>>,
}

impl LargeDirFs {
    fn new(entry_count: usize) -> Self {
        let mut listing = String::with_capacity(entry_count * 7);
        for i in 0..entry_count {
            listing.push_str(&format!("f{i:05}\n"));
        }
        let mut fids = HashMap::new();
        fids.insert(Fid::ROOT, MockFid::Root);
        Self {
            entry_count,
            listing: listing.into_bytes(),
            fids: Mutex::new(fids),
        }
    }

    fn qid_for(entry: &MockFid) -> Qid {
        match entry {
            MockFid::Root => Qid {
                kind: FileKind::Dir,
                version: 1,
                path: 1,
            },
            MockFid::File(name) => {
                let idx = name[1..].parse::<u64>().unwrap_or(0);
                Qid {
                    kind: FileKind::File,
                    version: 1,
                    path: idx + 2,
                }
            }
        }
    }

    fn is_valid_file(&self, name: &str) -> bool {
        name.len() == 6
            && name.starts_with('f')
            && name[1..]
                .parse::<usize>()
                .is_ok_and(|idx| idx < self.entry_count)
    }
}

#[async_trait]
impl FileServer for LargeDirFs {
    async fn walk(
        &self,
        fid: Fid,
        newfid: Fid,
        names: &[String],
    ) -> std::result::Result<Qid, ErrorCode> {
        let mut fids = self.fids.lock().unwrap();
        let mut current = fids.get(&fid).cloned().ok_or(ErrorCode::NotFound)?;
        for name in names {
            current = match current {
                MockFid::Root if self.is_valid_file(name) => MockFid::File(name.clone()),
                _ => return Err(ErrorCode::NotFound),
            };
        }
        let qid = Self::qid_for(&current);
        fids.insert(newfid, current);
        Ok(qid)
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> std::result::Result<Qid, ErrorCode> {
        if mode != OpenMode::Read {
            return Err(ErrorCode::NoAccess);
        }
        let fids = self.fids.lock().unwrap();
        let entry = fids.get(&fid).ok_or(ErrorCode::NotFound)?;
        Ok(Self::qid_for(entry))
    }

    async fn read(
        &self,
        fid: Fid,
        offset: u64,
        count: u32,
    ) -> std::result::Result<Vec<u8>, ErrorCode> {
        let fids = self.fids.lock().unwrap();
        let entry = fids.get(&fid).ok_or(ErrorCode::NotFound)?;
        let bytes: &[u8] = match entry {
            MockFid::Root => &self.listing,
            MockFid::File(name) => name.as_bytes(),
        };
        let start = usize::try_from(offset).unwrap_or(bytes.len());
        if start >= bytes.len() {
            return Ok(Vec::new());
        }
        let end = start.saturating_add(count as usize).min(bytes.len());
        Ok(bytes[start..end].to_vec())
    }

    async fn write(&self, _fid: Fid, _offset: u64, _data: &[u8]) -> Result<u32, ErrorCode> {
        Err(ErrorCode::NoAccess)
    }

    async fn create(
        &self,
        _fid: Fid,
        _newfid: Fid,
        _name: &str,
        _kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        Err(ErrorCode::NoAccess)
    }

    async fn remove(&self, _fid: Fid) -> Result<(), ErrorCode> {
        Err(ErrorCode::NoAccess)
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        let fids = self.fids.lock().unwrap();
        let entry = fids.get(&fid).ok_or(ErrorCode::NotFound)?;
        let (name, length) = match entry {
            MockFid::Root => ("/".to_string(), self.listing.len() as u64),
            MockFid::File(name) => (name.clone(), name.len() as u64),
        };
        Ok(Stat {
            qid: Self::qid_for(entry),
            name,
            length,
            writable: false,
            executable: false,
        })
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.discard(fid).await
    }

    async fn discard(&self, fid: Fid) -> Result<(), ErrorCode> {
        if fid != Fid::ROOT {
            self.fids.lock().unwrap().remove(&fid);
        }
        Ok(())
    }
}

#[test]
fn parse_dir_names_distinguishes_exact_limit_and_truncation() {
    let (exact, truncated) = parse_dir_names("a\n.\n..\n\nb\na/b\nc\na\n", 3);
    assert_eq!(exact, vec!["a", "b", "c"]);
    assert!(!truncated);

    let (capped, truncated) = parse_dir_names("a\nb\nc\nd\n", 3);
    assert_eq!(capped, vec!["a", "b", "c"]);
    assert!(truncated);
}

#[tokio::test]
async fn directory_entry_truncation_propagates_through_helpers_and_tools() {
    // 1. Small limit verifies propagation even when walk max_entries exceeds dir cap.
    let small_transport = InProcessTransport::new(Arc::new(LargeDirFs::new(6)));
    let small_ns = NamespaceFs::new(small_transport);

    let (entries, list_truncated) = small_ns.list_dir_entries_limited("/", 4).await.unwrap();
    assert_eq!(entries.len(), 4);
    assert!(list_truncated);

    let (walk_files, walk_truncated) = small_ns
        .walk_files_with_dir_limit("/", false, false, &[], 4, 100, 4, &|_| true)
        .await
        .unwrap();
    assert_eq!(walk_files.len(), 4);
    assert!(walk_truncated);

    // Exact cap without overflow must NOT report truncated.
    let (exact_entries, exact_truncated) = small_ns.list_dir_entries_limited("/", 6).await.unwrap();
    assert_eq!(exact_entries.len(), 6);
    assert!(!exact_truncated);

    // 2. Production MAX_NAMESPACE_DIR_ENTRIES cap propagates to list_dir, grep, and glob.
    let overflow_count = MAX_NAMESPACE_DIR_ENTRIES + 5;
    let transport = InProcessTransport::new(Arc::new(LargeDirFs::new(overflow_count)));
    let ctx = ToolContext::from_binding(
        ToolExecutionBinding::awaiting_host_projection(PathBuf::from("/"), PathBuf::new()),
        Arc::new(Config::default()),
    )
    .with_namespace(8, transport);

    let listed = ListDirTool::new()
        .execute(json!({"path": "/"}), &ctx)
        .await
        .unwrap();
    assert_eq!(listed["total"], MAX_NAMESPACE_DIR_ENTRIES);
    assert_eq!(listed["truncated"], true);

    let omitted_name = format!("f{:05}", overflow_count - 1);
    let grepped = GrepTool::new()
        .execute(
            json!({
                "pattern": omitted_name,
                "path": "/",
                "glob": omitted_name,
                "respect_gitignore": false
            }),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(grepped["total"], 0);
    assert_eq!(grepped["truncated"], true);

    let globbed = GlobTool::new()
        .execute(
            json!({
                "pattern": omitted_name,
                "path": "/",
                "respect_gitignore": false
            }),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(globbed["total"], 0);
    assert_eq!(globbed["truncated"], true);
}

#[derive(Clone)]
enum CountingNode {
    Root,
    File(usize),
}

/// Read-only aP tree with a flat directory of synthetic files and work counters.
struct CountingTreeFs {
    file_count: usize,
    listing: Vec<u8>,
    fids: Mutex<HashMap<Fid, CountingNode>>,
    file_walks: AtomicUsize,
    file_stats: AtomicUsize,
    file_opens: AtomicUsize,
    file_reads: AtomicUsize,
    clunks: AtomicUsize,
    discards: AtomicUsize,
    hold: &'static str,
    reached: tokio::sync::Notify,
}

impl CountingTreeFs {
    fn new(file_count: usize) -> Self {
        let mut listing = String::with_capacity(file_count * 7);
        for i in 0..file_count {
            listing.push_str(&format!("f{i:05}\n"));
        }
        let mut fids = HashMap::new();
        fids.insert(Fid::ROOT, CountingNode::Root);
        Self {
            file_count,
            listing: listing.into_bytes(),
            fids: Mutex::new(fids),
            file_walks: AtomicUsize::new(0),
            file_stats: AtomicUsize::new(0),
            file_opens: AtomicUsize::new(0),
            file_reads: AtomicUsize::new(0),
            clunks: AtomicUsize::new(0),
            discards: AtomicUsize::new(0),
            hold: "",
            reached: tokio::sync::Notify::new(),
        }
    }

    async fn pause(&self, stage: &str) {
        if self.hold == stage {
            self.reached.notify_one();
            std::future::pending::<()>().await;
        }
    }

    fn content(idx: usize) -> &'static [u8] {
        if idx % 2 == 0 { b"needle\n" } else { b"hay\n" }
    }

    fn qid_for(node: &CountingNode) -> Qid {
        match node {
            CountingNode::Root => Qid {
                kind: FileKind::Dir,
                version: 1,
                path: 1,
            },
            CountingNode::File(idx) => Qid {
                kind: FileKind::File,
                version: 1,
                path: *idx as u64 + 2,
            },
        }
    }

    fn parse_file(&self, name: &str) -> Option<usize> {
        name.strip_prefix('f')
            .and_then(|digits| digits.parse::<usize>().ok())
            .filter(|idx| *idx < self.file_count)
    }
}

#[async_trait]
impl FileServer for CountingTreeFs {
    async fn walk(
        &self,
        fid: Fid,
        newfid: Fid,
        names: &[String],
    ) -> std::result::Result<Qid, ErrorCode> {
        let qid = {
            let mut fids = self.fids.lock().unwrap();
            let mut current = fids.get(&fid).cloned().ok_or(ErrorCode::NotFound)?;
            for name in names {
                current = match current {
                    CountingNode::Root => {
                        CountingNode::File(self.parse_file(name).ok_or(ErrorCode::NotFound)?)
                    }
                    CountingNode::File(_) => return Err(ErrorCode::NotFound),
                };
            }
            if matches!(current, CountingNode::File(_)) {
                self.file_walks.fetch_add(1, Ordering::SeqCst);
            }
            let qid = Self::qid_for(&current);
            fids.insert(newfid, current);
            qid
        };
        self.pause("walk").await;
        Ok(qid)
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> std::result::Result<Qid, ErrorCode> {
        if mode != OpenMode::Read {
            return Err(ErrorCode::NoAccess);
        }
        let fids = self.fids.lock().unwrap();
        let node = fids.get(&fid).ok_or(ErrorCode::NotFound)?;
        if matches!(node, CountingNode::File(_)) {
            self.file_opens.fetch_add(1, Ordering::SeqCst);
        }
        Ok(Self::qid_for(node))
    }

    async fn read(
        &self,
        fid: Fid,
        offset: u64,
        count: u32,
    ) -> std::result::Result<Vec<u8>, ErrorCode> {
        let is_file = matches!(
            self.fids.lock().unwrap().get(&fid),
            Some(CountingNode::File(_))
        );
        self.pause(if is_file { "grep" } else { "listing" }).await;
        let fids = self.fids.lock().unwrap();
        let node = fids.get(&fid).ok_or(ErrorCode::NotFound)?;
        let bytes: &[u8] = match node {
            CountingNode::Root => &self.listing,
            CountingNode::File(idx) => Self::content(*idx),
        };
        let start = usize::try_from(offset).unwrap_or(bytes.len());
        if start >= bytes.len() {
            return Ok(Vec::new());
        }
        if matches!(node, CountingNode::File(_)) {
            self.file_reads.fetch_add(1, Ordering::SeqCst);
        }
        let end = start.saturating_add(count as usize).min(bytes.len());
        Ok(bytes[start..end].to_vec())
    }

    async fn write(&self, _fid: Fid, _offset: u64, _data: &[u8]) -> Result<u32, ErrorCode> {
        Err(ErrorCode::NoAccess)
    }

    async fn create(
        &self,
        _fid: Fid,
        newfid: Fid,
        _name: &str,
        kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        if self.hold == "create" {
            assert_eq!(kind, FileKind::Dir);
            self.fids.lock().unwrap().insert(newfid, CountingNode::Root);
            self.pause("create").await;
        }
        Err(ErrorCode::NoAccess)
    }

    async fn remove(&self, _fid: Fid) -> Result<(), ErrorCode> {
        Err(ErrorCode::NoAccess)
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        self.pause("stat").await;
        let fids = self.fids.lock().unwrap();
        let node = fids.get(&fid).ok_or(ErrorCode::NotFound)?;
        let (name, length) = match node {
            CountingNode::Root => ("/".to_string(), 0),
            CountingNode::File(idx) => {
                self.file_stats.fetch_add(1, Ordering::SeqCst);
                (format!("f{idx:05}"), Self::content(*idx).len() as u64)
            }
        };
        Ok(Stat {
            qid: Self::qid_for(node),
            name,
            length,
            writable: false,
            executable: false,
        })
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.clunks.fetch_add(1, Ordering::SeqCst);
        assert!(self.fids.lock().unwrap().remove(&fid).is_some());
        Ok(())
    }

    async fn discard(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.discards.fetch_add(1, Ordering::SeqCst);
        assert!(self.fids.lock().unwrap().remove(&fid).is_some());
        Ok(())
    }
}

#[tokio::test]
async fn successful_reads_clunk_and_rejected_reads_discard_the_walked_fid() {
    let fs = Arc::new(CountingTreeFs::new(1));
    let ns = NamespaceFs::new(InProcessTransport::new(fs.clone()));
    assert_eq!(
        ns.read_file_bytes("/f00000", 32).await.unwrap(),
        b"needle\n"
    );
    assert!(ns.read_file_bytes("/f00000", 1).await.is_err());
    assert_eq!(fs.clunks.load(Ordering::SeqCst), 1);
    assert_eq!(fs.discards.load(Ordering::SeqCst), 1);
    assert_eq!(fs.fids.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn cancelling_namespace_operations_discards_only_live_reservations() {
    use std::time::Duration;
    use tokio::time::timeout;
    for stage in ["walk", "stat", "listing", "create", "grep"] {
        let fs = Arc::new(CountingTreeFs {
            hold: stage,
            ..CountingTreeFs::new(1)
        });
        let transport = InProcessTransport::new(fs.clone());
        let ns = NamespaceFs::new(transport.clone());
        let operation = async {
            match stage {
                "walk" | "stat" => {
                    ns.stat("/f00000").await.unwrap();
                }
                "listing" => {
                    ns.list_dir_entries("/").await.unwrap();
                }
                "create" => {
                    ns.write_file("/new/doc", b"text").await.unwrap();
                }
                "grep" => {
                    let ctx = ToolContext::from_binding(
                        ToolExecutionBinding::awaiting_host_projection(
                            PathBuf::from("/"),
                            PathBuf::new(),
                        ),
                        Arc::new(Config::default()),
                    )
                    .with_namespace(8, transport);
                    GrepTool::new()
                        .execute(
                            json!({"pattern":"needle","path":"/","respect_gitignore":false}),
                            &ctx,
                        )
                        .await
                        .unwrap();
                }
                _ => unreachable!(),
            }
        };
        let deadline = Duration::from_secs(2);
        tokio::select! {
            () = operation => panic!("operation did not pause at {stage}"),
            result = timeout(deadline, fs.reached.notified()) => result.unwrap(),
        }
        timeout(deadline, async {
            while fs.fids.lock().unwrap().len() != 1 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(fs.fids.lock().unwrap().contains_key(&Fid::ROOT));
        assert_eq!(
            fs.discards.load(Ordering::SeqCst),
            if stage == "create" { 2 } else { 1 },
            "{stage}"
        );
        if stage != "grep" {
            assert_eq!(fs.clunks.load(Ordering::SeqCst), 0, "{stage}");
        } else {
            assert_eq!(fs.file_walks.load(Ordering::SeqCst), 1);
            assert_eq!(fs.file_stats.load(Ordering::SeqCst), 1);
        }
    }
}

#[tokio::test]
async fn edit_rejects_early_eof_with_a_stable_qid_and_releases_the_writer() {
    use alan_ap::{
        ImportedFileServer, Request, Response, read_tagged_request_frame, reference::MemFs,
        write_tagged_response_frame,
    };
    use alan_kernel::{Access, MountFs, Namespace};
    use tokio::io::BufReader;

    let mut mounts = Namespace::new();
    mounts.mount(
        "/work",
        InProcessTransport::new(Arc::new(MemFs::writable())),
        Access::ReadWrite,
    );
    let backend = InProcessTransport::new(Arc::new(MountFs::new(mounts)));
    let local = NamespaceFs::new(backend.clone());
    let path = "/work/notes";
    local.write_file(path, b"old tail").await.unwrap();
    let original = local.stat(path).await.unwrap();
    assert_eq!(original.length, 8);

    // Preserve the real metadata and writer lease, but the peer ends the
    // read after a valid, editable prefix.
    let (client, server) = tokio::io::duplex(4096);
    let (reader, mut writer) = tokio::io::split(server);
    let peer = tokio::spawn(async move {
        let mut reader = BufReader::new(reader);
        let mut dynamic = false;
        while let Some((tag, request)) = read_tagged_request_frame(&mut reader).await.unwrap() {
            let mut reply = backend.call(request.clone()).await;
            match (request, &mut reply) {
                (Request::Read { offset, .. }, Ok(Response::Read { data })) if !dynamic => {
                    data.truncate(3u64.saturating_sub(offset) as usize);
                }
                // After discard, expose the complete file with unknown length.
                (_, Ok(Response::Discard)) => dynamic = true,
                (_, Ok(Response::Stat { stat })) if dynamic => stat.length = 0,
                _ => {}
            }
            write_tagged_response_frame(&mut writer, tag, &reply)
                .await
                .unwrap();
        }
    });
    let (reader, writer) = tokio::io::split(client);
    let imported = ImportedFileServer::new(BufReader::new(reader), writer);
    let remote = NamespaceFs::new(InProcessTransport::new(Arc::new(imported)));
    assert_eq!(remote.read_file_bytes(path, 32).await.unwrap(), b"old");
    let edit = |bytes: &[u8]| Ok((std::str::from_utf8(bytes)?.replace("old", "new"), ()));
    let err = remote.edit_file(path, edit).await.unwrap_err();
    assert!(err.to_string().contains("Edit conflict"), "{err}");
    assert_eq!(local.stat(path).await.unwrap(), original);
    assert_eq!(local.read_file_bytes(path, 32).await.unwrap(), b"old tail");
    assert_eq!(remote.stat(path).await.unwrap().length, 0);
    remote.edit_file(path, edit).await.unwrap();
    assert_eq!(local.read_file_bytes(path, 32).await.unwrap(), b"new tail");
    drop(remote);
    tokio::time::timeout(std::time::Duration::from_secs(2), peer)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn grep_namespace_stops_walking_after_limit_and_preserves_exhaustive_order() {
    let early = Arc::new(CountingTreeFs::new(100));
    let early_ctx = ToolContext::from_binding(
        ToolExecutionBinding::awaiting_host_projection(PathBuf::from("/"), PathBuf::new()),
        Arc::new(Config::default()),
    )
    .with_namespace(8, InProcessTransport::new(early.clone()));
    let early_result = GrepTool::new()
        .execute(
            json!({
                "pattern": "needle",
                "path": "/",
                "limit": 1,
                "respect_gitignore": false
            }),
            &early_ctx,
        )
        .await
        .unwrap();
    assert_eq!(early_result["total"], 1);
    assert_eq!(early_result["truncated"], true);
    assert_eq!(early.file_walks.load(Ordering::SeqCst), 2);
    assert_eq!(early.file_stats.load(Ordering::SeqCst), 2);
    assert_eq!(early.file_opens.load(Ordering::SeqCst), 1);
    assert_eq!(early.file_reads.load(Ordering::SeqCst), 1);

    let exhaustive = Arc::new(CountingTreeFs::new(100));
    let ledger = Arc::new(Mutex::new(
        alan_agent_engine::tools::ToolExecutionObservations::default(),
    ));
    let exhaustive_ctx = ToolContext::from_binding(
        ToolExecutionBinding::awaiting_host_projection(PathBuf::from("/"), PathBuf::new()),
        Arc::new(Config::default()),
    )
    .with_namespace(8, InProcessTransport::new(exhaustive.clone()))
    .with_observations(Arc::clone(&ledger));
    let exhaustive_result = GrepTool::new()
        .execute(
            json!({
                "pattern": "needle",
                "path": "/",
                "limit": 100,
                "respect_gitignore": false
            }),
            &exhaustive_ctx,
        )
        .await
        .unwrap();
    assert_eq!(exhaustive_result["total"], 50);
    assert_eq!(exhaustive_result["truncated"], false);
    assert_eq!(exhaustive.file_stats.load(Ordering::SeqCst), 100);
    assert_eq!(exhaustive.file_opens.load(Ordering::SeqCst), 100);
    assert_eq!(exhaustive.file_reads.load(Ordering::SeqCst), 100);
    let matches = exhaustive_result["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 50);
    assert_eq!(matches[0]["path"], "/f00000");
    assert_eq!(matches[49]["path"], "/f00098");
    let observed = exhaustive_ctx.observed_read_paths();
    assert_eq!(observed.len(), 101);
    assert_eq!(observed[0], "/");
    assert_eq!(observed[1], "/f00000");
    assert_eq!(observed[100], "/f00099");
}

#[tokio::test]
async fn grep_namespace_exact_limit_at_last_file_is_not_truncated() {
    let fs = Arc::new(CountingTreeFs::new(1));
    let ctx = ToolContext::from_binding(
        ToolExecutionBinding::awaiting_host_projection(PathBuf::from("/"), PathBuf::new()),
        Arc::new(Config::default()),
    )
    .with_namespace(8, InProcessTransport::new(fs.clone()));
    let result = GrepTool::new()
        .execute(
            json!({
                "pattern": "needle",
                "path": "/",
                "limit": 1,
                "respect_gitignore": false
            }),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(result["total"], 1);
    assert_eq!(result["truncated"], false);
    assert_eq!(fs.file_walks.load(Ordering::SeqCst), 1);
    assert_eq!(fs.file_stats.load(Ordering::SeqCst), 1);
    assert_eq!(fs.file_opens.load(Ordering::SeqCst), 1);
    assert_eq!(fs.file_reads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn grep_namespace_filtered_tail_after_limit_is_truncated() {
    let fs = Arc::new(CountingTreeFs::new(2));
    let ctx = ToolContext::from_binding(
        ToolExecutionBinding::awaiting_host_projection(PathBuf::from("/"), PathBuf::new()),
        Arc::new(Config::default()),
    )
    .with_namespace(8, InProcessTransport::new(fs.clone()));
    let result = GrepTool::new()
        .execute(
            json!({
                "pattern": "needle",
                "path": "/",
                "limit": 1,
                "glob": "f00000",
                "respect_gitignore": false
            }),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(result["total"], 1);
    assert_eq!(result["truncated"], true);
    assert_eq!(fs.file_walks.load(Ordering::SeqCst), 2);
    assert_eq!(fs.file_stats.load(Ordering::SeqCst), 2);
    assert_eq!(fs.file_opens.load(Ordering::SeqCst), 1);
    assert_eq!(fs.file_reads.load(Ordering::SeqCst), 1);
}

#[path = "namespace_fs_tests/search_cost.rs"]
mod search_cost;

#[tokio::test]
async fn path_filters_avoid_metadata_reads_without_losing_observations() {
    let fs = Arc::new(CountingTreeFs::new(100));
    let ctx = ToolContext::from_binding(
        ToolExecutionBinding::awaiting_host_projection(PathBuf::from("/"), PathBuf::new()),
        Arc::new(Config::default()),
    )
    .with_namespace(8, InProcessTransport::new(fs.clone()))
    .with_observations(Arc::new(Mutex::new(Default::default())));
    let result = GrepTool::new()
        .execute(
            json!({
                "path":"/","pattern":"needle","glob":"f00098","respect_gitignore":false
            }),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(result["matches"][0]["path"], "/f00098");
    assert_eq!(result["truncated"], false);
    assert_eq!(ctx.observed_read_paths().len(), 101);
    assert_eq!(fs.file_stats.load(Ordering::SeqCst), 1);
    assert_eq!(fs.file_opens.load(Ordering::SeqCst), 1);
    let result = GlobTool::new()
        .execute(
            json!({
                "path":"/","pattern":"f00098","respect_gitignore":false
            }),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(result["matches"], json!(["/f00098"]));
    assert_eq!(fs.file_stats.load(Ordering::SeqCst), 2);
    assert_eq!(fs.file_opens.load(Ordering::SeqCst), 1);
    assert_eq!(fs.fids.lock().unwrap().len(), 1);
}

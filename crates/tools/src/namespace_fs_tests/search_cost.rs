//! Run the production tools with the same directory and inputs on each backend.
use super::*;
use alan_hostfs::{HostDirAccess, HostDirFs};
use alan_kernel::{Access, MountFs, Namespace};

struct Meter {
    fs: MountFs,
    requests: AtomicUsize,
    stats: AtomicUsize,
    bytes: AtomicUsize,
}
impl Meter {
    fn request(&self) {
        self.requests.fetch_add(1, Ordering::Relaxed);
    }
    fn reset(&self) -> [usize; 3] {
        [&self.requests, &self.stats, &self.bytes].map(|v| v.swap(0, Ordering::Relaxed))
    }
}
#[async_trait]
impl FileServer for Meter {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        self.request();
        self.fs.walk(fid, newfid, names).await
    }
    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        self.request();
        self.stats.fetch_add(1, Ordering::Relaxed);
        self.fs.stat(fid).await
    }
    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        self.request();
        self.fs.open(fid, mode).await
    }
    async fn read(&self, fid: Fid, offset: u64, count: u32) -> Result<Vec<u8>, ErrorCode> {
        self.request();
        let bytes = self.fs.read(fid, offset, count).await?;
        self.bytes.fetch_add(bytes.len(), Ordering::Relaxed);
        Ok(bytes)
    }
    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.request();
        self.fs.clunk(fid).await
    }

    async fn discard(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.request();
        self.fs.discard(fid).await
    }
    async fn write(&self, _: Fid, _: u64, _: &[u8]) -> Result<u32, ErrorCode> {
        Err(ErrorCode::NoAccess)
    }
    async fn create(&self, _: Fid, _: Fid, _: &str, _: FileKind) -> Result<Qid, ErrorCode> {
        Err(ErrorCode::NoAccess)
    }
    async fn remove(&self, _: Fid) -> Result<(), ErrorCode> {
        Err(ErrorCode::NoAccess)
    }
}

#[tokio::test]
#[ignore = "local search cost comparison, run with --ignored --nocapture"]
async fn production_search_fixture() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("tree");
    std::fs::create_dir(&dir).unwrap();
    for i in 0..200 {
        std::fs::write(
            dir.join(format!("f{i:03}.txt")),
            format!("line {i}\nneedle\n"),
        )
        .unwrap();
    }
    let native = crate::test_support::tool_context_with_root(
        temp.path().to_owned(),
        temp.path().join("tmp"),
        Arc::new(Config::default()),
    );
    let mut ns = Namespace::new();
    ns.mount(
        "/tree",
        InProcessTransport::new(Arc::new(
            HostDirFs::new(&dir, HostDirAccess::ReadOnly).unwrap(),
        )),
        Access::ReadOnly,
    );
    let meter = Arc::new(Meter {
        fs: MountFs::new(ns),
        requests: 0.into(),
        stats: 0.into(),
        bytes: 0.into(),
    });
    let mounted = ToolContext::from_binding(
        ToolExecutionBinding::awaiting_host_projection(PathBuf::from("/"), PathBuf::new()),
        Arc::new(Config::default()),
    )
    .with_namespace(8, InProcessTransport::new(meter.clone()));
    for (backend, ctx, path) in [
        ("native", &native, "tree"),
        ("namespace", &mounted, "/tree"),
    ] {
        for (case, pattern, glob, limit, expected) in [
            ("first", "needle", "*", 1, 1),
            ("late", "needle", "f199.txt", 5, 1),
            ("absent", "absent", "*", 5, 0),
            ("all", "needle", "*", 500, 200),
        ] {
            let args = json!({"path":path,"pattern":pattern,"glob":glob,"limit":limit,"respect_gitignore":false});
            for iteration in 0..4 {
                let start = std::time::Instant::now();
                let out = GrepTool::new().execute(args.clone(), ctx).await.unwrap();
                let us = start.elapsed().as_micros();
                let [requests, stats, bytes] = meter.reset();
                assert_eq!(out["total"], expected);
                assert_eq!(out["truncated"], case == "first");
                for (i, item) in out["matches"].as_array().unwrap().iter().enumerate() {
                    let index = if case == "late" { 199 } else { i };
                    assert!(
                        item["path"]
                            .as_str()
                            .unwrap()
                            .ends_with(&format!("f{index:03}.txt"))
                    );
                    assert_eq!(item["line"], 2);
                }
                eprintln!("SEARCH {backend} {case} {iteration} {us} {requests} {stats} {bytes}");
            }
        }
    }
}

#![allow(clippy::unwrap_used, reason = "integration fixture")]

use std::sync::Arc;

use alan_agent_engine::Config;
use alan_agent_engine::tools::{Tool, ToolContext, ToolExecutionBinding};
use alan_ap::{Fid, FileServer, InProcessTransport, OpenMode};
use alan_hostfs::{HostDirAccess, HostDirFs};
use alan_kernel::{Access, MountFs, Namespace};
use alan_tools::EditFileTool;
use serde_json::json;

fn mount(host: Arc<HostDirFs>) -> (ToolContext, Arc<MountFs>) {
    let mut ns = Namespace::new();
    ns.mount(
        "/mnt/work",
        InProcessTransport::new(host),
        Access::ReadWrite,
    );
    let view = Arc::new(MountFs::new(ns));
    let ctx = ToolContext::from_binding(
        ToolExecutionBinding::awaiting_host_projection("/mnt/work".into(), Default::default()),
        Arc::new(Config::default()),
    )
    .with_namespace(8, InProcessTransport::new(view.clone()))
    .with_observations(Default::default());
    (ctx, view)
}

#[tokio::test]
async fn exclusive_edit_observes_rejected_matches_and_keeps_the_same_writer() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("notes");
    std::fs::write(&path, "old old").unwrap();
    let host = Arc::new(HostDirFs::new(temp.path(), HostDirAccess::ReadWrite).unwrap());
    let (ctx, view) = mount(host.clone());
    let request = |old: &str| json!({"path":"notes", "old_string":old, "new_string":"new"});
    let tool = EditFileTool::new();
    let busy = Fid::fresh();
    view.walk(
        Fid::ROOT,
        busy,
        &["mnt".into(), "work".into(), "notes".into()],
    )
    .await
    .unwrap();
    view.open(busy, OpenMode::Write).await.unwrap();
    assert!(tool.execute(request("old old"), &ctx).await.is_err());
    assert!(ctx.observed_read_paths().is_empty());
    view.discard(busy).await.unwrap();
    for old in ["missing", "old"] {
        assert!(tool.execute(request(old), &ctx).await.is_err());
        assert_eq!(ctx.observed_read_paths(), ["/mnt/work/notes"]);
        assert_eq!(std::fs::read(&path).unwrap(), b"old old");
    }
    tool.execute(request("old old"), &ctx).await.unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"new");
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
    host.revoke();
    assert!(tool.execute(request("new"), &ctx).await.is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"new");
}

#[tokio::test]
async fn cancelled_edit_discards_the_writer_and_a_new_edit_can_acquire_it() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("notes");
    std::fs::write(&path, "old").unwrap();
    let (ctx, _) = mount(Arc::new(
        HostDirFs::new(temp.path(), HostDirAccess::ReadWrite).unwrap(),
    ));
    let request = json!({"path":"notes", "old_string":"old", "new_string":"new"});
    let tool = EditFileTool::new();
    // Pause at the first asynchronous read after the exclusive open.
    let mut pending = tool.execute(request.clone(), &ctx);
    tokio::select! {
        biased;
        result = &mut pending => panic!("edit finished before cancellation: {result:?}"),
        () = std::future::ready(()) => {}
    }
    let original = std::fs::File::open(&path).unwrap();
    assert!(original.try_lock().is_err());
    drop(pending);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while original.try_lock().is_err() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    drop(original);
    assert_eq!(std::fs::read(&path).unwrap(), b"old");
    tool.execute(request, &ctx).await.unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"new");
}

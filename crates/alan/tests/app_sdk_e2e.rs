//! End-to-end Unix-socket integration tests for `alan-app-sdk` <-> `AlanOsHost` (ADR-0069).

use std::sync::Arc;

use alan_agent_engine::{AgentProcessConfig, LlmClient, MockLlmProvider, ToolRegistry};
use alan_ap::ImportedFileServer;
use alan_ap::reference::MemFs;
use alan_app_sdk::{AlanAppClient, serve_fileserver_unix};
use alan_kernel::Access;
use alan_os_host::{AlanOsHost, HostBootConfig, HostEndpointPaths};
use tokio::io::BufReader;
use tokio::net::UnixStream;

#[tokio::test]
async fn app_sdk_bidirectional_export_and_attach_over_unix_sockets() {
    let tmp = tempfile::tempdir().unwrap();
    let app_sock = tmp.path().join("demo-app.ap.sock");
    let app_fs = Arc::new(MemFs::writable());
    let export_handle = serve_fileserver_unix(&app_sock, app_fs).await.unwrap();

    // Simulate `alan host serve --mount /mnt/demo-app=<app_sock>:rw` importing the app FileServer.
    let mount_stream = UnixStream::connect(&app_sock).await.unwrap();
    let (m_read, m_write) = mount_stream.into_split();
    let imported_app_fs: Arc<dyn alan_ap::FileServer> =
        Arc::new(ImportedFileServer::new(BufReader::new(m_read), m_write));

    let runtime_dir = tmp.path().join("host-rt");
    let paths = HostEndpointPaths::from_runtime_dir(&runtime_dir).unwrap();
    let config = HostBootConfig::ephemeral(
        AgentProcessConfig::default(),
        LlmClient::new(MockLlmProvider::new()),
        ToolRegistry::new(),
    )
    .with_namespace_mount("/mnt/demo-app", imported_app_fs, Access::ReadWrite);

    let host = AlanOsHost::boot(config, paths.clone()).await.unwrap();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
    let server_task = tokio::spawn(async move {
        host.serve_until(async move {
            let _ = shutdown_rx.await;
        })
        .await
    });

    // Attach thin `AlanAppClient` (which depends ONLY on `alan-ap`) to `namespace.ap.sock`.
    let client = AlanAppClient::connect_socket(&paths.socket, "/agent/root")
        .await
        .unwrap();

    // Verify `/agent/root` is reachable under `AgentActorView::Client`.
    let root_entries = client.list_dir("/agent/root").await.unwrap();
    assert!(root_entries.iter().any(|e| e == "machine"));

    // Verify `AgentActorView::Client` rejects writing engine-owned `/agent/root/io/output`.
    assert!(
        client
            .write_file("/agent/root/io/output", b"forbidden")
            .await
            .is_err(),
        "AgentActorView::Client must deny writes to engine-owned io/output"
    );

    // Verify bidirectional `aP` round-trip through `/mnt/demo-app` backed by the app's Unix socket.
    client
        .ap()
        .create_and_write("/mnt/demo-app/state.json", br#"{"ok":true}"#)
        .await
        .unwrap();
    let read_back = client.read_file("/mnt/demo-app/state.json").await.unwrap();
    assert_eq!(read_back, br#"{"ok":true}"#);

    drop(client);
    let _ = shutdown_tx.send(());
    server_task.await.unwrap().unwrap();
    export_handle.shutdown().await.unwrap();
    assert!(!app_sock.exists());
}

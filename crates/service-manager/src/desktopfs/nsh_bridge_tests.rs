#![cfg(unix)]

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

use super::nsh_bridge::{NshAgentBridge, NshAppDiscoveryManifest, UnixNshAgentBridge};

fn current_uid() -> u32 {
    // SAFETY: `geteuid` is always safe and cannot fail.
    #[allow(unsafe_code, reason = "POSIX geteuid for test fixture manifest UID")]
    unsafe {
        libc::geteuid()
    }
}

async fn spawn_mock_nsh_server(
    listener: UnixListener,
    label: &'static str,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (read_half, mut write_half) = stream.into_split();
            let mut lines = BufReader::new(read_half).lines();
            if let Ok(Some(line)) = lines.next_line().await {
                let req: Value = serde_json::from_str(&line).unwrap();
                let resp = json!({
                    "id": req["id"],
                    "ok": true,
                    "result": {
                        "protocol": "nsh-agent/0.3",
                        "components": [
                            { "ref": label, "role": "button", "label": label, "enabled": true }
                        ]
                    }
                });
                let mut wire = serde_json::to_vec(&resp).unwrap();
                wire.push(b'\n');
                let _ = write_half.write_all(&wire).await;
                let _ = write_half.flush().await;
            }
        }
    })
}

#[tokio::test]
async fn unix_nsh_bridge_discovers_both_alan_and_nsh_ui_sdk_manifests_over_live_sockets() {
    let dir = tempfile::Builder::new()
        .prefix("alan-nsh-both-")
        .tempdir_in("/tmp")
        .unwrap();
    let base = std::fs::canonicalize(dir.path()).unwrap();

    // 1. Alan.app style manifest (`app_id`, `socket`, explicit `uid`, `boot_id`)
    let alan_dir = base.join("alan-app");
    std::fs::create_dir_all(&alan_dir).unwrap();
    let alan_sock = alan_dir.join("control.sock");
    let alan_listener = UnixListener::bind(&alan_sock).unwrap();
    let alan_task = spawn_mock_nsh_server(alan_listener, "alan.send").await;
    let alan_manifest = NshAppDiscoveryManifest {
        app_id: "alan-gui".to_string(),
        protocol: "nsh-agent/0.3".to_string(),
        pid: std::process::id(),
        uid: current_uid(),
        boot_id: Some("boot-alan-1".to_string()),
        socket: alan_sock.clone(),
        viewport_socket: None,
        started_at: Some(1_700_000_000),
    };
    std::fs::write(
        alan_dir.join("app.json"),
        serde_json::to_vec_pretty(&alan_manifest).unwrap(),
    )
    .unwrap();

    // 2. `nsh-ui-sdk` style manifest (`app`, `socketPath`, `instanceId`, NO `uid`, NO `app_id`, NO `socket`)
    let sdk_dir = base.join("slowpage");
    std::fs::create_dir_all(&sdk_dir).unwrap();
    let sdk_sock = sdk_dir.join("control.sock");
    let sdk_listener = UnixListener::bind(&sdk_sock).unwrap();
    let sdk_task = spawn_mock_nsh_server(sdk_listener, "slowpage.next").await;
    std::fs::write(
        sdk_dir.join("app.json"),
        serde_json::to_vec_pretty(&json!({
            "protocol": "nsh-agent/0.3",
            "app": "slowpage",
            "pid": std::process::id(),
            "instanceId": "sdk-inst-1",
            "socketPath": sdk_sock,
            "startedAtMs": 1_700_000_000_123u64,
            "capabilities": ["snapshot", "act"]
        }))
        .unwrap(),
    )
    .unwrap();

    // 3. Combined manifest (`app` + `app_id`, `socket` + `socketPath`, prefers `app_id`)
    let merged_dir = base.join("m3");
    std::fs::create_dir_all(&merged_dir).unwrap();
    let merged_sock = merged_dir.join("control.sock");
    let merged_listener = UnixListener::bind(&merged_sock).unwrap();
    let merged_task = spawn_mock_nsh_server(merged_listener, "m3.analyze").await;
    std::fs::write(
        merged_dir.join("app.json"),
        serde_json::to_vec_pretty(&json!({
            "protocol": "nsh-agent/0.3",
            "app": "m3",
            "app_id": "systems.thinksmart.m3",
            "pid": std::process::id(),
            "uid": current_uid(),
            "socketPath": merged_sock,
            "socket": merged_sock,
            "startedAtMs": 1_700_000_000_456u64
        }))
        .unwrap(),
    )
    .unwrap();

    let bridge = UnixNshAgentBridge::new(vec![base]);
    let discovered = bridge.discover_all().await;
    assert_eq!(discovered.len(), 3, "discovered: {discovered:?}");

    let alan_ep = discovered
        .iter()
        .find(|ep| ep.app_id == "alan-gui")
        .expect("alan-gui discovered");
    assert_eq!(alan_ep.boot_id.as_deref(), Some("boot-alan-1"));

    let sdk_ep = discovered
        .iter()
        .find(|ep| ep.app_id == "slowpage")
        .expect("nsh-ui-sdk slowpage discovered");
    assert_eq!(sdk_ep.boot_id.as_deref(), Some("sdk-inst-1"));

    let merged_ep = discovered
        .iter()
        .find(|ep| ep.app_id == "systems.thinksmart.m3")
        .expect("merged m3 manifest normalized to app_id");

    // Verify live NDJSON snapshot round-trip + peer_cred check passes on all three sockets.
    let snap_alan = bridge.snapshot(alan_ep).await.unwrap();
    assert_eq!(snap_alan["components"][0]["ref"], "alan.send");
    let snap_sdk = bridge.snapshot(sdk_ep).await.unwrap();
    assert_eq!(snap_sdk["components"][0]["ref"], "slowpage.next");
    let snap_merged = bridge.snapshot(merged_ep).await.unwrap();
    assert_eq!(snap_merged["components"][0]["ref"], "m3.analyze");

    alan_task.abort();
    sdk_task.abort();
    merged_task.abort();
}

#[tokio::test]
async fn unix_nsh_bridge_rejects_cross_uid_symlinked_and_mismatched_sockets() {
    let dir = tempfile::Builder::new()
        .prefix("alan-nsh-sec-")
        .tempdir_in("/tmp")
        .unwrap();
    let base = std::fs::canonicalize(dir.path()).unwrap();

    let real_sock = base.join("real.sock");
    let _listener = UnixListener::bind(&real_sock).unwrap();

    // 1. Cross-UID manifest rejected even if socket itself is owned by current UID.
    let cross_uid_dir = base.join("cross-uid");
    std::fs::create_dir_all(&cross_uid_dir).unwrap();
    let wrong_uid = current_uid().wrapping_add(1);
    std::fs::write(
        cross_uid_dir.join("app.json"),
        serde_json::to_vec_pretty(&json!({
            "protocol": "nsh-agent/0.3",
            "app": "cross-uid-app",
            "pid": std::process::id(),
            "uid": wrong_uid,
            "socketPath": real_sock
        }))
        .unwrap(),
    )
    .unwrap();

    // 2. Symlinked socket rejected fail-closed at BOTH discovery AND connect time.
    let sym_dir = base.join("symlink-sock");
    std::fs::create_dir_all(&sym_dir).unwrap();
    let sym_sock = sym_dir.join("control.sock");
    std::os::unix::fs::symlink(&real_sock, &sym_sock).unwrap();
    std::fs::write(
        sym_dir.join("app.json"),
        serde_json::to_vec_pretty(&json!({
            "protocol": "nsh-agent/0.3",
            "app": "sym-app",
            "pid": std::process::id(),
            "socketPath": sym_sock
        }))
        .unwrap(),
    )
    .unwrap();

    // 3. Symlinked app.json rejected fail-closed.
    let sym_manifest_dir = base.join("symlink-manifest");
    std::fs::create_dir_all(&sym_manifest_dir).unwrap();
    let real_manifest = base.join("real-app.json");
    std::fs::write(
        &real_manifest,
        serde_json::to_vec_pretty(&json!({
            "protocol": "nsh-agent/0.3",
            "app": "sym-manifest-app",
            "pid": std::process::id(),
            "socketPath": real_sock
        }))
        .unwrap(),
    )
    .unwrap();
    std::os::unix::fs::symlink(&real_manifest, sym_manifest_dir.join("app.json")).unwrap();

    // 4. Conflicting `socket` and `socketPath` rejected fail-closed.
    let mismatch_dir = base.join("mismatch");
    std::fs::create_dir_all(&mismatch_dir).unwrap();
    let other_sock = base.join("other.sock");
    let _other_listener = UnixListener::bind(&other_sock).unwrap();
    std::fs::write(
        mismatch_dir.join("app.json"),
        serde_json::to_vec_pretty(&json!({
            "protocol": "nsh-agent/0.3",
            "app": "mismatch-app",
            "pid": std::process::id(),
            "socket": real_sock,
            "socketPath": other_sock
        }))
        .unwrap(),
    )
    .unwrap();

    let bridge =
        UnixNshAgentBridge::new(vec![cross_uid_dir, sym_dir, sym_manifest_dir, mismatch_dir]);
    assert!(
        bridge.discover_all().await.is_empty(),
        "cross-UID, symlinked socket, symlinked manifest, and conflicting socketPath must all be rejected"
    );

    // Direct connect against a symlinked socket must also fail closed with NoAccess.
    let forged_ep = super::nsh_bridge::NshBridgeEndpoint {
        app_id: "sym-app".to_string(),
        protocol: "nsh-agent/0.3".to_string(),
        socket_path: sym_sock,
        pid: Some(std::process::id()),
        boot_id: None,
    };
    let err = bridge.snapshot(&forged_ep).await.unwrap_err();
    assert_eq!(err.code, alan_ap::ErrorCode::NoAccess);
}

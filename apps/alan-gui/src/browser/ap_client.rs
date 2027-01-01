//! `aP` client helpers for `/mnt/browser` status, live screenshots, control commands, and
//! interactive takeover actions (never logging sensitive action text).

use std::time::Duration;

use alan_ap::ErrorCode;
use alan_shell::Shell;
use tokio::sync::{Notify, mpsc};

use crate::client::Session;
use crate::worker::Update;

use super::{
    BROWSER_MOUNT_PATH, BrowserActPayload, BrowserIntent, BrowserOp, BrowserStatusDto,
    BrowserUpdate, BrowserViewportFrame, BrowserViewportHintDto, MAX_SNAPSHOT_PREVIEW_BYTES,
    encode_png_data_uri, valid_tab_id,
};

const READ_TIMEOUT: Duration = Duration::from_secs(3);

/// Read `/mnt/browser/status` from the attached `aP` namespace; returns `None` if `/mnt/browser`
/// is not mounted on this Workstation Host.
pub async fn read_status(shell: &Shell) -> Option<BrowserStatusDto> {
    let bytes = tokio::time::timeout(
        READ_TIMEOUT,
        shell.cat(&format!("{BROWSER_MOUNT_PATH}/status")),
    )
    .await
    .ok()?
    .ok()?;
    if bytes.len() > 256 * 1024 {
        return None;
    }
    serde_json::from_slice::<BrowserStatusDto>(&bytes).ok()
}

/// Read the latest live screenshot PNG and sanitized DOM snapshot excerpt for `tab_id`.
///
/// Uses `Shell::cat` with a strict timeout because `browserfs` projects `snapshot.txt` and
/// `screenshot.png` as synthetic files with `stat.length == 0`. Gracefully reports
/// `blocked_by_takeover = true` when `/mnt/browser/tabs/<id>/screenshot.png` returns
/// `ErrorCode::NoAccess` (the real `browserfs` credential-isolation boundary during takeover).
pub async fn read_tab_frame(shell: &Shell, tab_id: &str) -> BrowserViewportFrame {
    let captured_at = chrono::Local::now().format("%H:%M:%S").to_string();
    if !valid_tab_id(tab_id) {
        return BrowserViewportFrame {
            tab_id: tab_id.to_string(),
            error: Some("Invalid browser tab identifier.".to_string()),
            captured_at,
            ..Default::default()
        };
    }

    let snap_path = format!("{BROWSER_MOUNT_PATH}/tabs/{tab_id}/snapshot.txt");
    let snapshot_text = tokio::time::timeout(READ_TIMEOUT, shell.cat(&snap_path))
        .await
        .ok()
        .and_then(Result::ok)
        .map(|b| {
            let slice = &b[..b.len().min(MAX_SNAPSHOT_PREVIEW_BYTES)];
            String::from_utf8_lossy(slice).into_owned()
        });

    let shot_path = format!("{BROWSER_MOUNT_PATH}/tabs/{tab_id}/screenshot.png");
    let shot_res = match tokio::time::timeout(READ_TIMEOUT, shell.cat(&shot_path)).await {
        Ok(res) => res,
        Err(_) => Err(ErrorCode::Io),
    };
    match shot_res {
        Ok(png) => {
            let png_bytes_len = png.len();
            match encode_png_data_uri(&png) {
                Some(uri) => BrowserViewportFrame {
                    tab_id: tab_id.to_string(),
                    png_bytes_len,
                    data_uri: Some(uri),
                    blocked_by_takeover: false,
                    snapshot_text,
                    error: None,
                    captured_at,
                },
                None => BrowserViewportFrame {
                    tab_id: tab_id.to_string(),
                    png_bytes_len,
                    data_uri: None,
                    blocked_by_takeover: false,
                    snapshot_text,
                    error: Some(
                        "Received invalid or oversized PNG frame from /mnt/browser.".into(),
                    ),
                    captured_at,
                },
            }
        }
        Err(ErrorCode::NoAccess) => BrowserViewportFrame {
            tab_id: tab_id.to_string(),
            png_bytes_len: 0,
            data_uri: None,
            blocked_by_takeover: true,
            snapshot_text,
            error: None,
            captured_at,
        },
        Err(code) => BrowserViewportFrame {
            tab_id: tab_id.to_string(),
            png_bytes_len: 0,
            data_uri: None,
            blocked_by_takeover: false,
            snapshot_text,
            error: Some(format!("Could not read screenshot.png ({code:?}).")),
            captured_at,
        },
    }
}

/// Write a single-line command (`release <tab_id>`, `takeover <tab_id> <reason>`,
/// `switch_backend isolated`, etc.) to `/mnt/browser/ctl`.
pub async fn write_ctl(shell: &Shell, command: &str) -> Result<(), ErrorCode> {
    let trimmed = command.trim();
    if trimmed.is_empty() || trimmed.contains(['\n', '\r', '\0']) {
        return Err(ErrorCode::BadRequest);
    }
    let mut wire = trimmed.as_bytes().to_vec();
    wire.push(b'\n');
    shell
        .write(&format!("{BROWSER_MOUNT_PATH}/ctl"), &wire)
        .await
}

/// Write an interactive takeover action to `/mnt/browser/tabs/<id>/act` and immediately zero
/// the serialized buffer if it carried text input.
pub async fn write_act(
    shell: &Shell,
    tab_id: &str,
    payload: &BrowserActPayload,
) -> Result<(), ErrorCode> {
    if !valid_tab_id(tab_id) {
        return Err(ErrorCode::BadRequest);
    }
    let mut wire = serde_json::to_vec(payload).map_err(|_| ErrorCode::BadRequest)?;
    let path = format!("{BROWSER_MOUNT_PATH}/tabs/{tab_id}/act");
    let res = shell.write(&path, &wire).await;
    wire.fill(0);
    res
}

/// Build a fail-closed `BrowserUpdate` when a `BrowserIntent` is rejected (e.g. session lost).
pub(crate) fn reject_intent(intent: BrowserIntent, message: String) -> BrowserUpdate {
    let BrowserIntent {
        key,
        request_id,
        op,
    } = intent;
    match op {
        BrowserOp::RefreshFrame { tab_id } => BrowserUpdate::Frame {
            key,
            request_id,
            frame: BrowserViewportFrame {
                tab_id,
                error: Some(message),
                captured_at: chrono::Local::now().format("%H:%M:%S").to_string(),
                ..Default::default()
            },
        },
        BrowserOp::ReleaseTakeover { .. } | BrowserOp::Ctl { .. } | BrowserOp::Act { .. } => {
            BrowserUpdate::OpResult {
                key,
                request_id,
                ok: false,
                message,
                blocked_by_takeover: false,
            }
        }
    }
}

/// Handle one `Intent::Browser` inside the attached `aP` worker loop.
pub(crate) async fn handle_intent(
    session: &Session,
    intent: BrowserIntent,
    dirty: &Notify,
    updates: &mpsc::UnboundedSender<Update>,
) {
    if intent.key != session.boot_id {
        let _ = updates.send(Update::Browser(reject_intent(
            intent,
            "Browser host changed before operation.".to_string(),
        )));
        return;
    }
    let BrowserIntent {
        key,
        request_id,
        op,
    } = intent;

    match op {
        BrowserOp::RefreshFrame { tab_id } => {
            let frame = read_tab_frame(&session.shell, &tab_id).await;
            let _ = updates.send(Update::Browser(BrowserUpdate::Frame {
                key,
                request_id,
                frame,
            }));
        }
        BrowserOp::ReleaseTakeover { tab_id } => {
            match session.release_browser_takeover(&tab_id).await {
                Ok(()) => {
                    dirty.notify_one();
                    let _ = updates.send(Update::Browser(BrowserUpdate::OpResult {
                        key,
                        request_id,
                        ok: true,
                        message: format!("Browser takeover released on `{tab_id}`."),
                        blocked_by_takeover: false,
                    }));
                }
                Err(err) => {
                    let _ = updates.send(Update::Browser(BrowserUpdate::OpResult {
                        key,
                        request_id,
                        ok: false,
                        message: format!("Browser takeover release failed: {err:#}"),
                        blocked_by_takeover: false,
                    }));
                }
            }
        }
        BrowserOp::Ctl { command } => match write_ctl(&session.shell, &command).await {
            Ok(()) => {
                dirty.notify_one();
                let verb = command.split_whitespace().next().unwrap_or("ctl");
                let _ = updates.send(Update::Browser(BrowserUpdate::OpResult {
                    key,
                    request_id,
                    ok: true,
                    message: format!("Browser `{verb}` applied."),
                    blocked_by_takeover: false,
                }));
            }
            Err(code) => {
                let _ = updates.send(Update::Browser(BrowserUpdate::OpResult {
                    key,
                    request_id,
                    ok: false,
                    message: format!("Browser control command failed ({code:?})."),
                    blocked_by_takeover: code == ErrorCode::NoAccess,
                }));
            }
        },
        BrowserOp::Act { tab_id, payload } => {
            let action_label = payload.action.as_str();
            let res = write_act(&session.shell, &tab_id, &payload).await;
            match res {
                Ok(()) => {
                    dirty.notify_one();
                    let _ = updates.send(Update::Browser(BrowserUpdate::OpResult {
                        key,
                        request_id,
                        ok: true,
                        message: format!("Browser action `{action_label}` completed."),
                        blocked_by_takeover: false,
                    }));
                }
                Err(ErrorCode::NoAccess) => {
                    let _ = updates.send(Update::Browser(BrowserUpdate::OpResult {
                        key,
                        request_id,
                        ok: false,
                        message: "Browser tab is in credential-isolated takeover; complete input directly in the isolated Chromium window, then click Resume Agent.".to_string(),
                        blocked_by_takeover: true,
                    }));
                }
                Err(code) => {
                    let _ = updates.send(Update::Browser(BrowserUpdate::OpResult {
                        key,
                        request_id,
                        ok: false,
                        message: format!("Browser action `{action_label}` failed ({code:?})."),
                        blocked_by_takeover: false,
                    }));
                }
            }
        }
    }
}

/// Explicit user-initiated handoff to focus the local isolated Chromium window during takeover.
///
/// Must be invoked off the NSH UI thread (e.g. via `blocking(...)`) after checking
/// `is_agent_action_in_progress()` on the UI thread. Never touches primary-browser cookie stores
/// under `~/Library/`.
#[cfg(target_os = "macos")]
pub fn focus_local_browser_window(hint: &BrowserViewportHintDto) -> Result<String, String> {
    let candidates = match hint.backend {
        super::BrowserBackendKind::Isolated => ["Chromium", "Google Chrome"],
        super::BrowserBackendKind::PrimaryBridge => ["Google Chrome", "Chromium"],
    };
    for app_name in candidates {
        if let Ok(status) = std::process::Command::new("open")
            .args(["-a", app_name])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            && status.success()
        {
            return Ok(format!(
                "Focused {app_name} for direct human completion ({}).",
                hint.window_title
            ));
        }
    }
    Err(format!(
        "Could not focus local browser window automatically; switch to `{}` manually and click Resume Agent when done.",
        hint.window_title
    ))
}

#[cfg(not(target_os = "macos"))]
pub fn focus_local_browser_window(hint: &BrowserViewportHintDto) -> Result<String, String> {
    Ok(format!(
        "Complete this step directly in your local browser window ({}), then click Resume Agent.",
        hint.window_title
    ))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex};

    use alan_ap::{ErrorCode, Fid, FileKind, FileServer, InProcessTransport, OpenMode, Qid, Stat};
    use alan_shell::Shell;
    use serde_json::Value;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixListener;
    use tokio::sync::{Notify, mpsc};

    use super::*;
    use crate::discovery::socket_path;

    const HOST_ONLY_MAC: &str = "deadbeef0123456789abcdef0123456789abcdef0123456789abcdef01234567";

    struct KeyedCtlState {
        takeover_active: bool,
        fids: HashMap<Fid, (String, Vec<u8>, bool)>,
    }

    /// Minimal `/mnt/browser/ctl` FileServer requiring Host-key authentication on `release`,
    /// mirroring managed `browser-fileserver` behavior in production.
    struct KeyedBrowserCtlFs {
        state: Mutex<KeyedCtlState>,
    }

    impl KeyedBrowserCtlFs {
        fn new() -> Self {
            Self {
                state: Mutex::new(KeyedCtlState {
                    takeover_active: true,
                    fids: HashMap::new(),
                }),
            }
        }

        fn is_locked(&self) -> bool {
            self.state.lock().unwrap().takeover_active
        }
    }

    type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

    impl FileServer for KeyedBrowserCtlFs {
        fn walk<'life0, 'life1, 'async_trait>(
            &'life0 self,
            fid: Fid,
            newfid: Fid,
            names: &'life1 [String],
        ) -> BoxFut<'async_trait, Result<Qid, ErrorCode>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                let mut g = self.state.lock().unwrap();
                let mut path = if fid == Fid::ROOT {
                    String::new()
                } else {
                    g.fids.get(&fid).ok_or(ErrorCode::NotFound)?.0.clone()
                };
                for name in names {
                    if !path.is_empty() {
                        path.push('/');
                    }
                    path.push_str(name);
                }
                let kind = if matches!(path.as_str(), "" | "mnt" | "mnt/browser") {
                    FileKind::Dir
                } else {
                    FileKind::File
                };
                g.fids.insert(newfid, (path, Vec::new(), false));
                Ok(Qid {
                    kind,
                    version: 1,
                    path: newfid.as_u64(),
                })
            })
        }

        fn open<'life0, 'async_trait>(
            &'life0 self,
            fid: Fid,
            _mode: OpenMode,
        ) -> BoxFut<'async_trait, Result<Qid, ErrorCode>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                Ok(Qid {
                    kind: FileKind::File,
                    version: 1,
                    path: fid.as_u64(),
                })
            })
        }

        fn read<'life0, 'async_trait>(
            &'life0 self,
            _fid: Fid,
            _offset: u64,
            _count: u32,
        ) -> BoxFut<'async_trait, Result<Vec<u8>, ErrorCode>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { Ok(Vec::new()) })
        }

        fn write<'life0, 'life1, 'async_trait>(
            &'life0 self,
            fid: Fid,
            _offset: u64,
            data: &'life1 [u8],
        ) -> BoxFut<'async_trait, Result<u32, ErrorCode>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                let mut g = self.state.lock().unwrap();
                let entry = g.fids.get_mut(&fid).ok_or(ErrorCode::NotFound)?;
                entry.1.extend_from_slice(data);
                entry.2 = true;
                Ok(data.len() as u32)
            })
        }

        fn stat<'life0, 'async_trait>(
            &'life0 self,
            fid: Fid,
        ) -> BoxFut<'async_trait, Result<Stat, ErrorCode>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                Ok(Stat {
                    name: "ctl".into(),
                    qid: Qid {
                        kind: FileKind::File,
                        version: 1,
                        path: fid.as_u64(),
                    },
                    length: 0,
                    executable: false,
                    writable: true,
                })
            })
        }

        fn create<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _fid: Fid,
            _newfid: Fid,
            _name: &'life1 str,
            _kind: FileKind,
        ) -> BoxFut<'async_trait, Result<Qid, ErrorCode>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { Err(ErrorCode::Unsupported) })
        }

        fn remove<'life0, 'async_trait>(
            &'life0 self,
            _fid: Fid,
        ) -> BoxFut<'async_trait, Result<(), ErrorCode>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { Err(ErrorCode::Unsupported) })
        }

        fn clunk<'life0, 'async_trait>(
            &'life0 self,
            fid: Fid,
        ) -> BoxFut<'async_trait, Result<(), ErrorCode>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                let mut g = self.state.lock().unwrap();
                let Some((path, buf, written)) = g.fids.remove(&fid) else {
                    return Ok(());
                };
                if written && path == "mnt/browser/ctl" {
                    let cmd = String::from_utf8_lossy(&buf).trim().to_string();
                    let parts: Vec<&str> = cmd.split_whitespace().collect();
                    if parts.first() == Some(&"release") {
                        if parts.get(1) == Some(&"tab-1") && parts.get(2) == Some(&HOST_ONLY_MAC) {
                            g.takeover_active = false;
                            return Ok(());
                        }
                        return Err(ErrorCode::NoAccess);
                    }
                }
                Ok(())
            })
        }

        fn discard<'life0, 'async_trait>(
            &'life0 self,
            fid: Fid,
        ) -> BoxFut<'async_trait, Result<(), ErrorCode>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                self.state.lock().unwrap().fids.remove(&fid);
                Ok(())
            })
        }
    }

    #[tokio::test]
    async fn release_takeover_routes_through_authenticated_host_socket_not_bare_ctl() {
        let short_id = &crate::client::fresh_uuid_v4()[..8];
        let dir = std::path::PathBuf::from("/tmp").join(format!("alan-br-{short_id}"));
        let sock = socket_path(&dir);
        if let Some(parent) = sock.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let listener = UnixListener::bind(&sock).unwrap();

        let keyed_fs = Arc::new(KeyedBrowserCtlFs::new());
        let host_fs: Arc<dyn FileServer> = keyed_fs.clone();
        let client_fs: Arc<dyn FileServer> = keyed_fs.clone();
        let host_shell = Shell::new(InProcessTransport::new(host_fs));
        let boot_id = "boot-keyed-1".to_string();
        let server_boot = boot_id.clone();

        // 1. Direct unauthenticated `/mnt/browser/ctl` release fails closed with NoAccess.
        let session = Session {
            shell: Shell::new(InProcessTransport::new(client_fs)),
            boot_id: boot_id.clone(),
            runtime_dir: dir.clone(),
        };
        assert_eq!(
            write_ctl(&session.shell, "release tab-1").await,
            Err(ErrorCode::NoAccess),
            "managed-key browserfs must reject bare unauthenticated release"
        );
        assert!(keyed_fs.is_locked());

        // 2. Host control socket handles two requests:
        //    (a) mismatched boot_id -> GUI must fail closed without unlocking;
        //    (b) matching boot_id -> Host signs `release tab-1 <mac>` and unlocks keyed fs.
        let server = tokio::spawn(async move {
            // Request 1: return wrong boot_id.
            let (mut s1, _) = listener.accept().await.unwrap();
            let len1 = s1.read_u32().await.unwrap() as usize;
            let mut buf1 = vec![0u8; len1];
            s1.read_exact(&mut buf1).await.unwrap();
            let req1: Value = serde_json::from_slice(&buf1).unwrap();
            assert_eq!(req1["op"], "release_browser_takeover");
            assert_eq!(req1["tab_id"], "tab-1");
            let resp1 = serde_json::to_vec(&serde_json::json!({
                "boot_id": "boot-wrong",
                "error": null
            }))
            .unwrap();
            s1.write_u32(resp1.len() as u32).await.unwrap();
            s1.write_all(&resp1).await.unwrap();

            // Request 2: authenticate on Host with HOST_ONLY_MAC and reply with matching boot_id.
            let (mut s2, _) = listener.accept().await.unwrap();
            let len2 = s2.read_u32().await.unwrap() as usize;
            let mut buf2 = vec![0u8; len2];
            s2.read_exact(&mut buf2).await.unwrap();
            let req2: Value = serde_json::from_slice(&buf2).unwrap();
            assert_eq!(req2["op"], "release_browser_takeover");
            let tab = req2["tab_id"].as_str().unwrap();
            write_ctl(&host_shell, &format!("release {tab} {HOST_ONLY_MAC}"))
                .await
                .unwrap();
            let resp2 = serde_json::to_vec(&serde_json::json!({
                "boot_id": server_boot,
                "error": null
            }))
            .unwrap();
            s2.write_u32(resp2.len() as u32).await.unwrap();
            s2.write_all(&resp2).await.unwrap();
        });

        let dirty = Notify::new();
        let (tx, mut rx) = mpsc::unbounded_channel();

        handle_intent(
            &session,
            BrowserIntent {
                key: boot_id.clone(),
                request_id: 101,
                op: BrowserOp::ReleaseTakeover {
                    tab_id: "tab-1".into(),
                },
            },
            &dirty,
            &tx,
        )
        .await;
        match rx.try_recv().unwrap() {
            Update::Browser(BrowserUpdate::OpResult {
                request_id: 101,
                ok: false,
                message,
                ..
            }) => assert!(message.contains("another boot"), "got {message}"),
            other => panic!("expected boot-mismatch failure, got {other:?}"),
        }
        assert!(keyed_fs.is_locked());

        handle_intent(
            &session,
            BrowserIntent {
                key: boot_id,
                request_id: 102,
                op: BrowserOp::ReleaseTakeover {
                    tab_id: "tab-1".into(),
                },
            },
            &dirty,
            &tx,
        )
        .await;
        assert!(matches!(
            rx.try_recv().unwrap(),
            Update::Browser(BrowserUpdate::OpResult {
                request_id: 102,
                ok: true,
                ..
            })
        ));
        assert!(
            !keyed_fs.is_locked(),
            "authenticated Host control release must unlock managed-key takeover"
        );

        server.await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

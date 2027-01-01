use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use alan_ap::{
    ErrorCode, Fid, FileKind, FileServer, Offset, OpenMode, Qid, Stat, Stream, export_file_server,
};
use serde_json::json;
use tokio::io::BufReader;
use tokio::net::UnixListener;
use tokio::sync::watch;

use super::*;
use crate::companion::CompanionPlatformKind;

#[derive(Clone)]
struct MockSysState {
    attested: bool,
    secure_input: SecureInputState,
    lock_state: String,
    native_overlay: bool,
    virtual_seat: bool,
    idle_secs: Option<f64>,
    idle_source: String,
    clipboard_count: u64,
    clipboard_text: Option<String>,
    clipboard_sensitive: bool,
    overlay_ctls: Vec<String>,
}

impl MockSysState {
    fn niri() -> Self {
        Self {
            attested: false,
            secure_input: SecureInputState::Unverifiable,
            lock_state: "unlocked".into(),
            native_overlay: false,
            virtual_seat: false,
            idle_secs: None,
            idle_source: "unavailable".into(),
            clipboard_count: 1,
            clipboard_text: Some("niri-secret".into()),
            clipboard_sensitive: false,
            overlay_ctls: Vec::new(),
        }
    }
}

#[derive(Clone, Copy)]
enum MockDomain {
    Win,
    Security,
    Input,
    Clipboard,
}

type MockFidMap = HashMap<Fid, (Vec<String>, Vec<u8>, bool)>;

struct MockSysServer {
    domain: MockDomain,
    state: Arc<Mutex<MockSysState>>,
    sec_stream: Stream,
    eof_rx: watch::Receiver<bool>,
    fids: tokio::sync::Mutex<MockFidMap>,
}

impl MockSysServer {
    fn new(
        domain: MockDomain,
        state: Arc<Mutex<MockSysState>>,
        sec_stream: Stream,
        eof_rx: watch::Receiver<bool>,
    ) -> Self {
        Self {
            domain,
            state,
            sec_stream,
            eof_rx,
            fids: tokio::sync::Mutex::new(HashMap::new()),
        }
    }
}

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

impl FileServer for MockSysServer {
    fn walk<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _fid: Fid,
        newfid: Fid,
        names: &'life1 [String],
    ) -> BoxFuture<'async_trait, Result<Qid, ErrorCode>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let kind = if names.last().map(String::as_str) == Some("events") {
                FileKind::Stream
            } else {
                FileKind::File
            };
            self.fids
                .lock()
                .await
                .insert(newfid, (names.to_vec(), Vec::new(), false));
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
    ) -> BoxFuture<'async_trait, Result<Qid, ErrorCode>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let fids = self.fids.lock().await;
            let (path, _, _) = fids.get(&fid).ok_or(ErrorCode::NotFound)?;
            let kind = if path.last().map(String::as_str) == Some("events") {
                FileKind::Stream
            } else {
                FileKind::File
            };
            Ok(Qid {
                kind,
                version: 1,
                path: fid.as_u64(),
            })
        })
    }

    fn read<'life0, 'async_trait>(
        &'life0 self,
        fid: Fid,
        offset: Offset,
        count: u32,
    ) -> BoxFuture<'async_trait, Result<Vec<u8>, ErrorCode>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let path = self
                .fids
                .lock()
                .await
                .get(&fid)
                .map(|(p, _, _)| p.clone())
                .ok_or(ErrorCode::NotFound)?;
            if path.as_slice() == ["events"] {
                let mut eof_rx = self.eof_rx.clone();
                if *eof_rx.borrow() {
                    return Ok(Vec::new());
                }
                tokio::select! {
                    biased;
                    _ = eof_rx.changed() => {
                        if *eof_rx.borrow() {
                            return Ok(Vec::new());
                        }
                        return Ok(self.sec_stream.read(offset, count).await);
                    }
                    bytes = self.sec_stream.read(offset, count) => {
                        return Ok(bytes);
                    }
                }
            }
            let st = self.state.lock().map_err(|_| ErrorCode::Io)?.clone();
            let path_refs: Vec<&str> = path.iter().map(String::as_str).collect();
            let bytes: Vec<u8> = match (self.domain, path_refs.as_slice()) {
                (MockDomain::Security, ["status"]) => serde_json::to_vec(&json!({
                    "secure_input": st.secure_input,
                    "lock_state": st.lock_state,
                    "privacy_shield_enforced": st.attested,
                    "native_overlay_supported": st.native_overlay,
                }))
                .map_err(|_| ErrorCode::Io)?,
                (MockDomain::Security, ["secure_input"]) => {
                    let label = match st.secure_input {
                        SecureInputState::Inactive => "inactive\n",
                        SecureInputState::Active => "active\n",
                        SecureInputState::Unverifiable => "unverifiable\n",
                    };
                    label.as_bytes().to_vec()
                }
                (MockDomain::Security, ["lock_state"]) => {
                    format!("{}\n", st.lock_state).into_bytes()
                }
                (MockDomain::Input, ["status"]) => serde_json::to_vec(&json!({
                    "idle_secs": st.idle_secs,
                    "idle_source": st.idle_source,
                    "virtual_seat_supported": st.virtual_seat,
                }))
                .map_err(|_| ErrorCode::Io)?,
                (MockDomain::Win, ["windows"]) => b"w-10\n".to_vec(),
                (MockDomain::Win, ["windows", "w-10", "meta.json"]) => serde_json::to_vec(&json!({
                    "id": "w-10",
                    "app_id": "systems.thinksmart.cadio",
                    "title": "Cadio",
                    "pid": 7777
                }))
                .map_err(|_| ErrorCode::Io)?,
                (MockDomain::Clipboard, ["status"]) => serde_json::to_vec(&json!({
                    "change_count": st.clipboard_count,
                    "source_app": "cadio",
                    "sensitive_hint": st.clipboard_sensitive,
                    "primary_available": false,
                }))
                .map_err(|_| ErrorCode::Io)?,
                (MockDomain::Clipboard, ["text"]) => {
                    if st.clipboard_sensitive || st.secure_input != SecureInputState::Inactive {
                        return Err(ErrorCode::SecretRedacted);
                    }
                    st.clipboard_text.unwrap_or_default().into_bytes()
                }
                _ => return Err(ErrorCode::NotFound),
            };
            let start = usize::try_from(offset).unwrap_or(bytes.len());
            if start >= bytes.len() {
                return Ok(Vec::new());
            }
            let end = start.saturating_add(count as usize).min(bytes.len());
            Ok(bytes[start..end].to_vec())
        })
    }

    fn write<'life0, 'life1, 'async_trait>(
        &'life0 self,
        fid: Fid,
        _offset: Offset,
        data: &'life1 [u8],
    ) -> BoxFuture<'async_trait, Result<u32, ErrorCode>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let mut fids = self.fids.lock().await;
            let entry = fids.get_mut(&fid).ok_or(ErrorCode::NotFound)?;
            entry.1.extend_from_slice(data);
            entry.2 = true;
            Ok(data.len() as u32)
        })
    }

    fn stat<'life0, 'async_trait>(
        &'life0 self,
        fid: Fid,
    ) -> BoxFuture<'async_trait, Result<Stat, ErrorCode>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let path = self
                .fids
                .lock()
                .await
                .get(&fid)
                .map(|(p, _, _)| p.clone())
                .ok_or(ErrorCode::NotFound)?;
            let is_stream = path.as_slice() == ["events"];
            Ok(Stat {
                name: path.last().cloned().unwrap_or_default(),
                qid: Qid {
                    kind: if is_stream {
                        FileKind::Stream
                    } else {
                        FileKind::File
                    },
                    version: 1,
                    path: fid.as_u64(),
                },
                length: if is_stream {
                    self.sec_stream.len_sync()
                } else {
                    0
                },
                executable: false,
                writable: path.as_slice() == ["ctl"],
            })
        })
    }

    fn create<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _fid: Fid,
        _newfid: Fid,
        _name: &'life1 str,
        _kind: FileKind,
    ) -> BoxFuture<'async_trait, Result<Qid, ErrorCode>>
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
    ) -> BoxFuture<'async_trait, Result<(), ErrorCode>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move { Err(ErrorCode::Unsupported) })
    }

    fn clunk<'life0, 'async_trait>(
        &'life0 self,
        fid: Fid,
    ) -> BoxFuture<'async_trait, Result<(), ErrorCode>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let entry = self.fids.lock().await.remove(&fid);
            if let Some((path, buf, wrote)) = entry
                && wrote
                && matches!(self.domain, MockDomain::Security)
                && path.as_slice() == ["ctl"]
            {
                let cmd = String::from_utf8_lossy(&buf).trim().to_string();
                let mut st = self.state.lock().map_err(|_| ErrorCode::Io)?;
                if !st.native_overlay && cmd.starts_with("overlay-") {
                    return Err(ErrorCode::Unsupported);
                }
                st.overlay_ctls.push(cmd);
            }
            Ok(())
        })
    }

    fn discard<'life0, 'async_trait>(
        &'life0 self,
        fid: Fid,
    ) -> BoxFuture<'async_trait, Result<(), ErrorCode>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            self.fids.lock().await.remove(&fid);
            Ok(())
        })
    }
}

fn spawn_mock_sysfs_dir(
    dir: &Path,
    state: Arc<Mutex<MockSysState>>,
    sec_stream: Stream,
) -> (Arc<SysFsRuntime>, watch::Sender<bool>, watch::Sender<bool>) {
    let rt = SysFsRuntime::start().unwrap_or_else(|| panic!("start mock sysfs runtime"));
    let (stop_tx, stop_rx) = watch::channel(false);
    let (eof_tx, eof_rx) = watch::channel(false);
    let specs = [
        (SOCK_WIN, MockDomain::Win),
        (SOCK_SECURITY, MockDomain::Security),
        (SOCK_INPUT, MockDomain::Input),
        (SOCK_CLIPBOARD, MockDomain::Clipboard),
    ];
    for (sock_name, domain) in specs {
        let sock_path = dir.join(sock_name);
        let st = Arc::clone(&state);
        let stream_clone = sec_stream.clone();
        let mut rx = stop_rx.clone();
        let eof_clone = eof_rx.clone();
        let (bound_tx, bound_rx) = mpsc::sync_channel::<()>(1);
        rt.handle.spawn(async move {
            let listener = UnixListener::bind(&sock_path)
                .unwrap_or_else(|e| panic!("bind {}: {e}", sock_path.display()));
            let _ = bound_tx.send(());
            loop {
                tokio::select! {
                    _ = rx.changed() => {
                        if *rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        let Ok((conn, _)) = accepted else { break };
                        let srv = Arc::new(MockSysServer::new(
                            domain,
                            Arc::clone(&st),
                            stream_clone.clone(),
                            eof_clone.clone(),
                        ));
                        tokio::spawn(async move {
                            let (r, w) = conn.into_split();
                            let _ = export_file_server(srv, BufReader::new(r), w).await;
                        });
                    }
                }
            }
        });
        let _ = bound_rx.recv_timeout(Duration::from_secs(2));
    }
    (rt, stop_tx, eof_tx)
}

struct ShortSocketTempDir(PathBuf);

impl ShortSocketTempDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        // Stay well under macOS's 104-byte `SUN_LEN` Unix socket limit.
        let dir = PathBuf::from(format!("/tmp/asys-{tag}-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("mkdir {}: {e}", dir.display()));
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ShortSocketTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn sysfs_driver_upgrades_from_niri_to_alan_comp_and_drives_native_overlay() {
    let tmp = ShortSocketTempDir::new("drv");
    let dir = tmp.path().to_path_buf();

    let state = Arc::new(Mutex::new(MockSysState::niri()));
    let sec_stream = Stream::new();
    let (_server_rt, stop_tx, _eof_tx) = spawn_mock_sysfs_dir(&dir, Arc::clone(&state), sec_stream);

    let driver = SysFsCompanionDriver::try_connect_dir(dir, false)
        .unwrap_or_else(|| panic!("connect sysfs driver"));

    // Step 2 `niri` posture: Unverifiable secure input, no native overlay, fail-closed clipboard.
    let niri_caps = driver.probe_capabilities();
    assert_eq!(
        niri_caps.platform,
        CompanionPlatformKind::LinuxSysFs {
            compositor_attested: false,
            native_overlay: false,
            virtual_seat: false,
        }
    );
    assert_eq!(driver.secure_input_state(), SecureInputState::Unverifiable);
    assert!(driver.hid_idle_sample().is_none());
    assert!(driver.create_overlay_controller().is_none());

    let apps = driver.list_running_apps();
    assert_eq!(apps.len(), 1);
    assert_eq!(apps[0].id, "systems.thinksmart.cadio");
    assert_eq!(apps[0].pid, Some(7777));

    let mut serial = None;
    let redacted = driver
        .read_selection_snapshot(false, &mut serial)
        .unwrap_or_else(|| panic!("expected authoritative clear on SecretRedacted"));
    assert_eq!(redacted, SelectionPayload::default());
    assert_eq!(serial, Some(1));

    // Live upgrade to `alan-comp`: zero client code changes!
    {
        let mut st = state.lock().unwrap_or_else(|e| panic!("lock: {e}"));
        st.attested = true;
        st.secure_input = SecureInputState::Inactive;
        st.native_overlay = true;
        st.virtual_seat = true;
        st.idle_secs = Some(2.5);
        st.idle_source = "libinput_physical".into();
        st.clipboard_count = 2;
        st.clipboard_text = Some("attested-selection".into());
    }

    let comp_caps = driver.probe_capabilities();
    assert_eq!(
        comp_caps.platform,
        CompanionPlatformKind::LinuxSysFs {
            compositor_attested: true,
            native_overlay: true,
            virtual_seat: true,
        }
    );
    assert!(comp_caps.can_activate_tier2());
    assert_eq!(driver.secure_input_state(), SecureInputState::Inactive);
    assert_eq!(
        driver.hid_idle_sample(),
        Some(HidIdleSample {
            idle_secs: 2.5,
            source: HidIdleSource::PhysicalHid,
        })
    );
    let payload = driver
        .read_selection_snapshot(false, &mut serial)
        .unwrap_or_else(|| panic!("expected attested clipboard"));
    assert_eq!(
        payload.clipboard_text.as_deref(),
        Some("attested-selection")
    );
    assert_eq!(serial, Some(2));

    // Native overlay writes `/mnt/sys/security/ctl` and confirms via ack callback.
    let mut overlay = driver
        .create_overlay_controller()
        .unwrap_or_else(|| panic!("expected SysFsNativeOverlay"));
    let acked_visible = Arc::new(AtomicBool::new(false));
    let ack_flag = Arc::clone(&acked_visible);
    overlay.sync_with_ack(
        &OverlayRenderSpec {
            visible: true,
            click_through: true,
            suspended_for_secure_input: false,
            tier_label: "Tier 2".into(),
            active_app_id: Some("systems.thinksmart.cadio".into()),
            ..OverlayRenderSpec::default()
        },
        Some(Box::new(move |displayed, _gen| {
            ack_flag.store(displayed, Ordering::SeqCst);
        })),
    );
    assert!(acked_visible.load(Ordering::SeqCst));
    overlay.hide_and_close();

    let ctls = state
        .lock()
        .unwrap_or_else(|e| panic!("lock: {e}"))
        .overlay_ctls
        .clone();
    assert!(ctls.iter().any(|c| c.starts_with("overlay-show ")));
    assert!(ctls.iter().any(|c| c == "overlay-hide"));

    let _ = stop_tx.send(true);
}

#[test]
fn sysfs_revocation_monitor_streams_lock_events_and_fails_closed_on_stream_eof() {
    let tmp = ShortSocketTempDir::new("rev");
    let dir = tmp.path().to_path_buf();

    let state = Arc::new(Mutex::new(MockSysState::niri()));
    let sec_stream = Stream::new();
    // Historical event written before monitor attaches must NOT replay spuriously.
    sec_stream.append_sync(b"{\"kind\":\"lock_changed\",\"data\":{\"lock_state\":\"locked\"}}\n");

    let (_server_rt, stop_tx, eof_tx) =
        spawn_mock_sysfs_dir(&dir, Arc::clone(&state), sec_stream.clone());
    let driver = SysFsCompanionDriver::try_connect_dir(dir, false)
        .unwrap_or_else(|| panic!("connect sysfs driver"));

    let (ev_tx, ev_rx) = mpsc::channel::<SystemRevocationEvent>();
    let guard = driver
        .install_revocation_monitor(Arc::new(move |ev| {
            let _ = ev_tx.send(ev);
        }))
        .unwrap_or_else(|| panic!("install revocation monitor"));
    assert!(guard.is_armed());
    assert!(ev_rx.recv_timeout(Duration::from_millis(80)).is_err());

    // Live lock transition triggers immediate ScreenLocked revocation.
    sec_stream.append_sync(b"{\"kind\":\"lock_changed\",\"data\":{\"lock_state\":\"locked\"}}\n");
    assert_eq!(
        ev_rx.recv_timeout(Duration::from_secs(2)).ok(),
        Some(SystemRevocationEvent::ScreenLocked)
    );

    // Live emergency revocation triggers SessionResigned.
    sec_stream.append_sync(b"{\"kind\":\"emergency_revoked\",\"data\":{\"source\":\"ctl\"}}\n");
    assert_eq!(
        ev_rx.recv_timeout(Duration::from_secs(2)).ok(),
        Some(SystemRevocationEvent::SessionResigned)
    );

    // Unexpected EOF on the events stream MUST disarm the guard and emit MonitorLost fail-closed.
    let _ = eof_tx.send(true);
    assert_eq!(
        ev_rx.recv_timeout(Duration::from_secs(2)).ok(),
        Some(SystemRevocationEvent::MonitorLost)
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(1);
    while guard.is_armed() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!guard.is_armed());

    drop(guard);
    let _ = stop_tx.send(true);
}

#[test]
fn sysfs_revocation_monitor_fails_closed_on_unrecognized_initial_lock_state_and_revokes_if_locked()
{
    assert_eq!(parse_lock_state_leaf("unlocked\n"), Ok(None));
    assert_eq!(
        parse_lock_state_leaf("locked\n"),
        Ok(Some(SystemRevocationEvent::ScreenLocked))
    );
    assert_eq!(
        parse_lock_state_leaf("sleeping"),
        Ok(Some(SystemRevocationEvent::SystemWillSleep))
    );
    assert_eq!(
        parse_lock_state_leaf("resigned"),
        Ok(Some(SystemRevocationEvent::SessionResigned))
    );
    assert_eq!(parse_lock_state_leaf(""), Err(ErrorCode::Io));
    assert_eq!(parse_lock_state_leaf("unknown_state"), Err(ErrorCode::Io));

    let tmp = ShortSocketTempDir::new("lck");
    let dir = tmp.path().to_path_buf();
    let state = Arc::new(Mutex::new(MockSysState::niri()));
    state
        .lock()
        .unwrap_or_else(|e| panic!("lock: {e}"))
        .lock_state = "garbled".into();
    let sec_stream = Stream::new();
    let (_server_rt, stop_tx, _eof_tx) = spawn_mock_sysfs_dir(&dir, Arc::clone(&state), sec_stream);
    let driver = SysFsCompanionDriver::try_connect_dir(dir, false)
        .unwrap_or_else(|| panic!("connect sysfs driver"));

    // Unrecognized initial `lock_state` MUST refuse to arm (fail closed).
    let (ev_tx, ev_rx) = mpsc::channel::<SystemRevocationEvent>();
    assert!(
        driver
            .install_revocation_monitor(Arc::new(move |ev| {
                let _ = ev_tx.send(ev);
            }))
            .is_none(),
        "monitor must not arm when initial lock_state is unrecognized"
    );
    assert!(ev_rx.try_recv().is_err());

    // Already-locked initial `lock_state` arms and immediately emits ScreenLocked.
    state
        .lock()
        .unwrap_or_else(|e| panic!("lock: {e}"))
        .lock_state = "locked".into();
    let (ev_tx2, ev_rx2) = mpsc::channel::<SystemRevocationEvent>();
    let guard = driver
        .install_revocation_monitor(Arc::new(move |ev| {
            let _ = ev_tx2.send(ev);
        }))
        .unwrap_or_else(|| panic!("install revocation monitor on locked state"));
    assert_eq!(
        ev_rx2.recv_timeout(Duration::from_secs(2)).ok(),
        Some(SystemRevocationEvent::ScreenLocked)
    );

    drop(guard);
    let _ = stop_tx.send(true);
}

//! Pure-`aP` Linux Companion driver (`SysFsCompanionDriver`) speaking directly to
//! `/srv/sys-{win,security,input,clipboard}` Unix sockets (`ADR-0076`, OpenSpec Task 2.1).
//!
//! Preferred ahead of [`super::DirectWaylandDriver`] whenever `/mnt/sys/security` is reachable so
//! `Alan.app` upgrades smoothly from Step 2 `niri` (`Unverifiable`, `LayerShellOverlay` fallback)
//! to Steps 3–4 `alan-comp` (`Inactive`/`Active`, compositor-native overlay, physical HID idle)
//! without changing a single client code path or linking C toolkit bindings.

use std::collections::BTreeMap;
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use alan_ap::{ErrorCode, Fid, FileServer, ImportedFileServer, OpenMode};
use serde::{Deserialize, Serialize};
use tokio::io::BufReader;
use tokio::net::UnixStream;
use tokio::runtime::{Builder as RuntimeBuilder, Handle as RuntimeHandle};
use tokio::sync::watch;

use super::super::{
    CompanionTccStatus, HidIdleSample, HidIdleSource, OverlayAckCallback, OverlayRenderSpec,
    PlatformAppSummary, SecureInputState, SelectionPayload, SystemRevocationEvent,
};
use super::logind::handle_watcher_exit;
use super::{LinuxCompanionDriver, LinuxCompanionOverlay, LinuxRevocationGuard};

/// Environment variable overriding the `/mnt/sys/*` Unix socket directory.
#[cfg(target_os = "linux")]
pub(crate) const ENV_ALAN_SYSFS_DIR: &str = "ALAN_SYSFS_DIR";

const SOCK_WIN: &str = "sys-win.sock";
const SOCK_SECURITY: &str = "sys-security.sock";
const SOCK_INPUT: &str = "sys-input.sock";
const SOCK_CLIPBOARD: &str = "sys-clipboard.sock";

const AP_IO_TIMEOUT: Duration = Duration::from_secs(2);
const SYNC_WAIT_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_READ_BYTES: usize = 512 * 1024;
const MAX_EVENT_LINE_BYTES: usize = 64 * 1024;
const MAX_WINDOWS_ENUMERATED: usize = 256;

#[derive(Debug, Deserialize)]
struct SysSecurityStatusDto {
    secure_input: SecureInputState,
    #[serde(default)]
    privacy_shield_enforced: bool,
    #[serde(default)]
    native_overlay_supported: bool,
}

#[derive(Debug, Deserialize)]
struct SysInputStatusDto {
    idle_secs: Option<f64>,
    idle_source: String,
    #[serde(default)]
    virtual_seat_supported: bool,
}

#[derive(Debug, Deserialize)]
struct SysWindowMetaDto {
    id: String,
    #[serde(default)]
    app_id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    pid: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct SysClipboardStatusDto {
    change_count: u64,
    #[serde(default)]
    source_app: Option<String>,
    #[serde(default)]
    sensitive_hint: bool,
    #[serde(default)]
    primary_available: bool,
}

#[derive(Debug, Deserialize)]
struct SysEventDto {
    kind: String,
    #[serde(default)]
    data: serde_json::Value,
}

#[derive(Debug, Serialize)]
struct SysOverlayRuntimeStateDto {
    visible: bool,
    click_through: bool,
    tier_label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    active_app_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    active_action: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cursor_target: Option<(i32, i32)>,
    takeover_hint: String,
    generation: u64,
}

/// Dedicated background Tokio runtime hosting all `aP` Unix-socket I/O for `SysFsCompanionDriver`
/// so synchronous `LinuxCompanionDriver` calls never panic inside or outside another Tokio runtime.
struct SysFsRuntime {
    handle: RuntimeHandle,
    shutdown_tx: watch::Sender<bool>,
    worker: std::sync::Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl SysFsRuntime {
    fn start() -> Option<Arc<Self>> {
        let (tx, rx) = mpsc::sync_channel::<Option<(RuntimeHandle, watch::Sender<bool>)>>(1);
        let worker = std::thread::Builder::new()
            .name("alan-sysfs-ap".into())
            .spawn(move || {
                let Ok(rt) = RuntimeBuilder::new_current_thread().enable_all().build() else {
                    let _ = tx.send(None);
                    return;
                };
                let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
                if tx.send(Some((rt.handle().clone(), shutdown_tx))).is_err() {
                    return;
                }
                rt.block_on(async move {
                    while shutdown_rx.changed().await.is_ok() {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                });
            })
            .ok()?;

        let (handle, shutdown_tx) = rx.recv_timeout(SYNC_WAIT_TIMEOUT).ok()??;
        Some(Arc::new(Self {
            handle,
            shutdown_tx,
            worker: std::sync::Mutex::new(Some(worker)),
        }))
    }

    fn run_sync<T, F>(&self, fut: F) -> Result<T, ErrorCode>
    where
        T: Send + 'static,
        F: std::future::Future<Output = Result<T, ErrorCode>> + Send + 'static,
    {
        let (tx, rx) = mpsc::sync_channel(1);
        self.handle.spawn(async move {
            let outcome = match tokio::time::timeout(AP_IO_TIMEOUT, fut).await {
                Ok(res) => res,
                Err(_) => Err(ErrorCode::Io),
            };
            let _ = tx.send(outcome);
        });
        rx.recv_timeout(SYNC_WAIT_TIMEOUT)
            .map_err(|_| ErrorCode::Io)?
    }
}

impl Drop for SysFsRuntime {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Ok(mut guard) = self.worker.lock()
            && let Some(join) = guard.take()
            && join.thread().id() != std::thread::current().id()
        {
            let _ = join.join();
        }
    }
}

/// Resolve the default `/mnt/sys/*` Unix socket directory (`ALAN_SYSFS_DIR` or
/// `$XDG_RUNTIME_DIR/alan/sys`).
#[cfg(target_os = "linux")]
pub(crate) fn resolve_sysfs_socket_dir() -> Option<PathBuf> {
    if let Some(raw) = std::env::var_os(ENV_ALAN_SYSFS_DIR) {
        let path = PathBuf::from(raw);
        if !path.as_os_str().is_empty() && path.is_absolute() {
            return Some(path);
        }
        return None;
    }
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")?;
    let path = PathBuf::from(runtime_dir).join("alan").join("sys");
    path.is_absolute().then_some(path)
}

fn is_unix_socket(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_socket())
}

async fn connect_ap(
    sock_path: &Path,
) -> Result<
    ImportedFileServer<
        BufReader<tokio::net::unix::OwnedReadHalf>,
        tokio::net::unix::OwnedWriteHalf,
    >,
    ErrorCode,
> {
    let stream = UnixStream::connect(sock_path)
        .await
        .map_err(|_| ErrorCode::Io)?;
    let (read_half, write_half) = stream.into_split();
    Ok(ImportedFileServer::new(
        BufReader::new(read_half),
        write_half,
    ))
}

async fn ap_read_all(
    client: &dyn FileServer,
    parts: &[&str],
    max_bytes: usize,
) -> Result<Vec<u8>, ErrorCode> {
    let fid = Fid::fresh();
    let names: Vec<String> = parts.iter().map(|s| (*s).to_string()).collect();
    client.walk(Fid::ROOT, fid, &names).await?;
    if let Err(err) = client.open(fid, OpenMode::Read).await {
        let _ = client.clunk(fid).await;
        return Err(err);
    }
    let mut out = Vec::new();
    let mut offset = 0u64;
    loop {
        match client.read(fid, offset, 8192).await {
            Ok(chunk) if chunk.is_empty() => break,
            Ok(chunk) => {
                if out.len().saturating_add(chunk.len()) > max_bytes {
                    let _ = client.clunk(fid).await;
                    return Err(ErrorCode::Io);
                }
                offset = offset.saturating_add(chunk.len() as u64);
                out.extend_from_slice(&chunk);
            }
            Err(err) => {
                let _ = client.clunk(fid).await;
                return Err(err);
            }
        }
    }
    client.clunk(fid).await?;
    Ok(out)
}

async fn ap_write_ctl(
    client: &dyn FileServer,
    parts: &[&str],
    payload: &str,
) -> Result<(), ErrorCode> {
    let fid = Fid::fresh();
    let names: Vec<String> = parts.iter().map(|s| (*s).to_string()).collect();
    client.walk(Fid::ROOT, fid, &names).await?;
    if let Err(err) = client.open(fid, OpenMode::Write).await {
        let _ = client.clunk(fid).await;
        return Err(err);
    }
    if let Err(err) = client.write(fid, 0, payload.as_bytes()).await {
        let _ = client.clunk(fid).await;
        return Err(err);
    }
    client.clunk(fid).await
}

fn parse_lock_state_leaf(raw: &str) -> Result<Option<SystemRevocationEvent>, ErrorCode> {
    match raw.trim() {
        "unlocked" => Ok(None),
        "locked" => Ok(Some(SystemRevocationEvent::ScreenLocked)),
        "sleeping" => Ok(Some(SystemRevocationEvent::SystemWillSleep)),
        "resigned" | "session_inactive" => Ok(Some(SystemRevocationEvent::SessionResigned)),
        _ => Err(ErrorCode::Io),
    }
}

fn map_lock_state_to_revocation(lock_state: &str) -> Option<SystemRevocationEvent> {
    parse_lock_state_leaf(lock_state).ok().flatten()
}

fn map_security_event_to_revocation(event: &SysEventDto) -> Option<SystemRevocationEvent> {
    match event.kind.as_str() {
        "lock_changed" => event
            .data
            .get("lock_state")
            .and_then(serde_json::Value::as_str)
            .and_then(map_lock_state_to_revocation),
        "emergency_revoked" => Some(SystemRevocationEvent::SessionResigned),
        _ => None,
    }
}

fn map_idle_source(raw: &str) -> Option<HidIdleSource> {
    match raw.trim() {
        "libinput_physical" => Some(HidIdleSource::PhysicalHid),
        "ext_idle_notify" => Some(HidIdleSource::WaylandExtIdle),
        "logind_hint" => Some(HidIdleSource::LogindHint),
        _ => None,
    }
}

fn parse_secure_input_leaf(raw: &str) -> SecureInputState {
    match raw.trim() {
        "inactive" => SecureInputState::Inactive,
        "active" => SecureInputState::Active,
        _ => SecureInputState::Unverifiable,
    }
}

/// Native compositor overlay controller writing `overlay-show` / `overlay-hide` to
/// `/mnt/sys/security/ctl` (`alan-comp` Steps 3–4).
struct SysFsNativeOverlay {
    runtime: Arc<SysFsRuntime>,
    security_sock: PathBuf,
    generation: AtomicU64,
}

impl SysFsNativeOverlay {
    fn new(runtime: Arc<SysFsRuntime>, security_sock: PathBuf) -> Self {
        Self {
            runtime,
            security_sock,
            generation: AtomicU64::new(0),
        }
    }

    fn send_ctl(&self, line: String) -> Result<(), ErrorCode> {
        let sock = self.security_sock.clone();
        self.runtime.run_sync(async move {
            let client = connect_ap(&sock).await?;
            ap_write_ctl(&client, &["ctl"], &line).await
        })
    }
}

impl LinuxCompanionOverlay for SysFsNativeOverlay {
    fn sync_with_ack(&mut self, spec: &OverlayRenderSpec, on_ack: Option<OverlayAckCallback>) {
        let should_show = spec.visible && spec.click_through && !spec.suspended_for_secure_input;
        let next_gen = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let result = if should_show {
            let dto = SysOverlayRuntimeStateDto {
                visible: true,
                click_through: true,
                tier_label: spec.tier_label.clone(),
                active_app_id: spec.active_app_id.clone(),
                active_action: spec.active_action.clone(),
                cursor_target: spec.cursor_target,
                takeover_hint: spec.takeover_hint.clone(),
                generation: next_gen,
            };
            match serde_json::to_string(&dto) {
                Ok(json_str) => self.send_ctl(format!("overlay-show {json_str}")),
                Err(_) => Err(ErrorCode::BadRequest),
            }
        } else {
            self.send_ctl("overlay-hide".to_string())
        };

        if let Some(cb) = on_ack {
            match result {
                Ok(()) => cb(should_show, should_show.then_some(next_gen)),
                Err(_) => cb(false, None),
            }
        }
    }

    fn hide_and_close(&mut self) {
        let _ = self.send_ctl("overlay-hide".to_string());
    }
}

struct SysFsRevocationDropHandle {
    stop_tx: watch::Sender<bool>,
    #[cfg(target_os = "linux")]
    _logind_guard: Option<LinuxRevocationGuard>,
}

impl Drop for SysFsRevocationDropHandle {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(true);
    }
}

/// Pure-`aP` Linux Companion driver backed by `/srv/sys-{win,security,input,clipboard}`.
pub(crate) struct SysFsCompanionDriver {
    socket_dir: PathBuf,
    runtime: Arc<SysFsRuntime>,
    allow_host_fallbacks: bool,
    #[cfg(target_os = "linux")]
    fallback_wayland: Option<super::wayland_session::WaylandSessionClient>,
}

impl SysFsCompanionDriver {
    /// Attempt to connect to the default `/mnt/sys/*` socket directory (`ALAN_SYSFS_DIR` or
    /// `$XDG_RUNTIME_DIR/alan/sys`).
    #[cfg(target_os = "linux")]
    pub(crate) fn try_connect() -> Option<Self> {
        let dir = resolve_sysfs_socket_dir()?;
        Self::try_connect_dir(dir, true)
    }

    /// Connect to an explicit `/mnt/sys/*` socket directory after verifying `sys-security.sock`
    /// responds to a live `aP` status probe.
    pub(crate) fn try_connect_dir(socket_dir: PathBuf, allow_host_fallbacks: bool) -> Option<Self> {
        let sec_sock = socket_dir.join(SOCK_SECURITY);
        if !is_unix_socket(&sec_sock) {
            return None;
        }
        let runtime = SysFsRuntime::start()?;
        #[cfg(target_os = "linux")]
        let fallback_wayland = allow_host_fallbacks
            .then(super::wayland_session::WaylandSessionClient::try_connect)
            .flatten();
        let driver = Self {
            socket_dir,
            runtime,
            allow_host_fallbacks,
            #[cfg(target_os = "linux")]
            fallback_wayland,
        };
        // Fail closed unless `/mnt/sys/security/status` answers over `aP`.
        driver.fetch_security_status().ok()?;
        Some(driver)
    }

    fn fetch_security_status(&self) -> Result<SysSecurityStatusDto, ErrorCode> {
        let sock = self.socket_dir.join(SOCK_SECURITY);
        let bytes = self.runtime.run_sync(async move {
            let client = connect_ap(&sock).await?;
            ap_read_all(&client, &["status"], MAX_READ_BYTES).await
        })?;
        serde_json::from_slice(&bytes).map_err(|_| ErrorCode::Io)
    }

    fn fetch_input_status(&self) -> Result<SysInputStatusDto, ErrorCode> {
        let sock = self.socket_dir.join(SOCK_INPUT);
        let bytes = self.runtime.run_sync(async move {
            let client = connect_ap(&sock).await?;
            ap_read_all(&client, &["status"], MAX_READ_BYTES).await
        })?;
        serde_json::from_slice(&bytes).map_err(|_| ErrorCode::Io)
    }

    fn layer_shell_fallback_available(&self) -> bool {
        if !self.allow_host_fallbacks {
            return false;
        }
        #[cfg(target_os = "linux")]
        {
            super::layer_shell::probe_layer_shell_available()
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }
}

impl LinuxCompanionDriver for SysFsCompanionDriver {
    fn probe_capabilities(&self) -> CompanionTccStatus {
        let Ok(sec) = self.fetch_security_status() else {
            return CompanionTccStatus::unavailable();
        };
        let input = self.fetch_input_status().ok();
        let compositor_attested =
            sec.secure_input != SecureInputState::Unverifiable && sec.privacy_shield_enforced;
        let overlay_available =
            sec.native_overlay_supported || self.layer_shell_fallback_available();
        let virtual_seat = input.is_some_and(|st| st.virtual_seat_supported);
        CompanionTccStatus::linux_sysfs(compositor_attested, overlay_available, virtual_seat)
    }

    fn secure_input_state(&self) -> SecureInputState {
        let sock = self.socket_dir.join(SOCK_SECURITY);
        let Ok(bytes) = self.runtime.run_sync(async move {
            let client = connect_ap(&sock).await?;
            ap_read_all(&client, &["secure_input"], 256).await
        }) else {
            return SecureInputState::Unverifiable;
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return SecureInputState::Unverifiable;
        };
        parse_secure_input_leaf(text)
    }

    fn hid_idle_sample(&self) -> Option<HidIdleSample> {
        if let Ok(st) = self.fetch_input_status()
            && let Some(source) = map_idle_source(&st.idle_source)
            && let Some(idle_secs) = st.idle_secs
            && idle_secs.is_finite()
            && idle_secs >= 0.0
        {
            return Some(HidIdleSample { idle_secs, source });
        }
        // Under Step 2 `niri` (before `alan-comp` exposes `libinput_physical` idle on
        // `/mnt/sys/input`), fall back to Wayland `ext-idle-notify-v1` / `logind` hints.
        #[cfg(target_os = "linux")]
        if self.allow_host_fallbacks {
            return self
                .fallback_wayland
                .as_ref()
                .and_then(super::wayland_session::WaylandSessionClient::idle_sample)
                .or_else(super::logind::read_logind_idle_sample);
        }
        None
    }

    fn list_running_apps(&self) -> Vec<PlatformAppSummary> {
        let sock = self.socket_dir.join(SOCK_WIN);
        let Ok(metas) = self.runtime.run_sync(async move {
            let client = connect_ap(&sock).await?;
            let list_bytes = ap_read_all(&client, &["windows"], MAX_READ_BYTES).await?;
            let list_text = String::from_utf8(list_bytes).map_err(|_| ErrorCode::Io)?;
            let mut out = Vec::new();
            for win_id in list_text
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .take(MAX_WINDOWS_ENUMERATED)
            {
                if let Ok(meta_bytes) =
                    ap_read_all(&client, &["windows", win_id, "meta.json"], MAX_READ_BYTES).await
                    && let Ok(meta) = serde_json::from_slice::<SysWindowMetaDto>(&meta_bytes)
                {
                    out.push(meta);
                }
            }
            Ok(out)
        }) else {
            return Vec::new();
        };

        let mut dedup: BTreeMap<String, PlatformAppSummary> = BTreeMap::new();
        for meta in metas {
            let key = if !meta.app_id.trim().is_empty() {
                meta.app_id.trim().to_string()
            } else {
                meta.id.clone()
            };
            let display_name = if !meta.title.trim().is_empty() {
                meta.title.trim().to_string()
            } else {
                key.clone()
            };
            dedup
                .entry(key.to_ascii_lowercase())
                .or_insert_with(|| PlatformAppSummary {
                    id: key.clone(),
                    bundle_id: (!meta.app_id.trim().is_empty()).then_some(meta.app_id),
                    display_name,
                    pid: meta.pid,
                });
        }
        dedup.into_values().collect()
    }

    fn read_selection_snapshot(
        &self,
        secure_input_blocks: bool,
        last_serial: &mut Option<isize>,
    ) -> Option<SelectionPayload> {
        if secure_input_blocks {
            return None;
        }
        let sock = self.socket_dir.join(SOCK_CLIPBOARD);
        let prev_serial = *last_serial;
        let outcome = self.runtime.run_sync(async move {
            let client = connect_ap(&sock).await?;
            let status_bytes = ap_read_all(&client, &["status"], MAX_READ_BYTES).await?;
            let status: SysClipboardStatusDto =
                serde_json::from_slice(&status_bytes).map_err(|_| ErrorCode::Io)?;
            if status.change_count == 0 {
                return Err(ErrorCode::Unsupported);
            }
            let serial = (status.change_count & (isize::MAX as u64)) as isize;
            if prev_serial == Some(serial) {
                return Ok(None);
            }
            if status.sensitive_hint {
                return Ok(Some((serial, SelectionPayload::default())));
            }
            let clipboard_text = match ap_read_all(&client, &["text"], MAX_READ_BYTES).await {
                Ok(bytes) => {
                    let s = String::from_utf8_lossy(&bytes).into_owned();
                    (!s.is_empty()).then_some(s)
                }
                Err(ErrorCode::SecretRedacted) => {
                    return Ok(Some((serial, SelectionPayload::default())));
                }
                Err(err) => return Err(err),
            };
            let active_selection = if status.primary_available {
                match ap_read_all(&client, &["primary"], MAX_READ_BYTES).await {
                    Ok(bytes) => {
                        let s = String::from_utf8_lossy(&bytes).into_owned();
                        (!s.is_empty()).then_some(s)
                    }
                    Err(ErrorCode::SecretRedacted) => {
                        return Ok(Some((serial, SelectionPayload::default())));
                    }
                    Err(err) => return Err(err),
                }
            } else {
                None
            };
            Ok(Some((
                serial,
                SelectionPayload {
                    clipboard_text,
                    active_selection,
                    source_app: status.source_app,
                    source_window_title: None,
                },
            )))
        });

        match outcome {
            Ok(Some((serial, payload))) => {
                *last_serial = Some(serial);
                Some(payload)
            }
            #[cfg(target_os = "linux")]
            Err(ErrorCode::Unsupported) if self.allow_host_fallbacks => self
                .fallback_wayland
                .as_ref()
                .and_then(|client| client.read_selection_snapshot(last_serial)),
            Ok(None) | Err(_) => None,
        }
    }

    fn install_revocation_monitor(
        &self,
        on_event: Arc<dyn Fn(SystemRevocationEvent) + Send + Sync>,
    ) -> Option<LinuxRevocationGuard> {
        let sec = self.fetch_security_status().ok()?;
        let compositor_attested =
            sec.secure_input != SecureInputState::Unverifiable && sec.privacy_shield_enforced;
        let sock = self.socket_dir.join(SOCK_SECURITY);
        let armed = Arc::new(AtomicBool::new(true));

        // On an unattested Step 2 compositor (`niri`) where `/mnt/sys/security/events` does not
        // yet mirror `systemd-logind` lock/sleep signals, compose the live `logind` watcher and
        // fail closed if neither is armed.
        #[cfg(target_os = "linux")]
        let logind_guard = if self.allow_host_fallbacks && !compositor_attested {
            let armed_for_logind = Arc::clone(&armed);
            let on_event_for_logind = Arc::clone(&on_event);
            let guard = super::logind::install_logind_revocation_monitor(Arc::new(move |ev| {
                if ev == SystemRevocationEvent::MonitorLost {
                    armed_for_logind.store(false, Ordering::Release);
                }
                on_event_for_logind(ev);
            }))?;
            Some(guard)
        } else {
            None
        };
        #[cfg(not(target_os = "linux"))]
        let _ = compositor_attested;

        let (stop_tx, mut stop_rx) = watch::channel(false);
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), ErrorCode>>(1);

        let armed_task = Arc::clone(&armed);
        self.runtime.handle.spawn(async move {
            let client = match tokio::time::timeout(AP_IO_TIMEOUT, connect_ap(&sock)).await {
                Ok(Ok(c)) => c,
                _ => {
                    armed_task.store(false, Ordering::Release);
                    let _ = ready_tx.send(Err(ErrorCode::Io));
                    return;
                }
            };
            let ev_fid = Fid::fresh();
            if client
                .walk(Fid::ROOT, ev_fid, &["events".to_string()])
                .await
                .is_err()
                || client.open(ev_fid, OpenMode::Read).await.is_err()
            {
                let _ = client.clunk(ev_fid).await;
                armed_task.store(false, Ordering::Release);
                let _ = ready_tx.send(Err(ErrorCode::Io));
                return;
            }
            let mut offset = match client.stat(ev_fid).await {
                Ok(st) => st.length,
                Err(_) => {
                    let _ = client.clunk(ev_fid).await;
                    armed_task.store(false, Ordering::Release);
                    let _ = ready_tx.send(Err(ErrorCode::Io));
                    return;
                }
            };

            // Fail closed unless the initial `lock_state` leaf is read and recognized before
            // arming so an unreadable or already-locked session can never slip past activation.
            let initial_revocation = match tokio::time::timeout(
                AP_IO_TIMEOUT,
                ap_read_all(&client, &["lock_state"], 128),
            )
            .await
            {
                Ok(Ok(bytes)) => match std::str::from_utf8(&bytes)
                    .map_err(|_| ErrorCode::Io)
                    .and_then(parse_lock_state_leaf)
                {
                    Ok(rev) => rev,
                    Err(code) => {
                        let _ = client.clunk(ev_fid).await;
                        armed_task.store(false, Ordering::Release);
                        let _ = ready_tx.send(Err(code));
                        return;
                    }
                },
                Ok(Err(code)) => {
                    let _ = client.clunk(ev_fid).await;
                    armed_task.store(false, Ordering::Release);
                    let _ = ready_tx.send(Err(code));
                    return;
                }
                Err(_) => {
                    let _ = client.clunk(ev_fid).await;
                    armed_task.store(false, Ordering::Release);
                    let _ = ready_tx.send(Err(ErrorCode::Io));
                    return;
                }
            };

            let _ = ready_tx.send(Ok(()));
            if let Some(ev) = initial_revocation {
                on_event(ev);
            }

            let mut line_buf = Vec::<u8>::new();
            let mut stopped_intentionally = false;
            loop {
                let read_outcome = tokio::select! {
                    biased;
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            stopped_intentionally = true;
                            break;
                        }
                        continue;
                    }
                    res = client.read(ev_fid, offset, 4096) => res,
                };

                match read_outcome {
                    Ok(chunk) if chunk.is_empty() => {
                        // Unexpected EOF on live `events` stream -> fail closed (`MonitorLost`).
                        break;
                    }
                    Ok(chunk) => {
                        offset = offset.saturating_add(chunk.len() as u64);
                        if line_buf.len().saturating_add(chunk.len()) > MAX_EVENT_LINE_BYTES {
                            // Oversized malformed event line -> fail closed.
                            break;
                        }
                        line_buf.extend_from_slice(&chunk);
                        while let Some(pos) = line_buf.iter().position(|&b| b == b'\n') {
                            let line_bytes: Vec<u8> = line_buf.drain(..=pos).collect();
                            if let Ok(event) = serde_json::from_slice::<SysEventDto>(&line_bytes)
                                && let Some(rev) = map_security_event_to_revocation(&event)
                            {
                                on_event(rev);
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
            let _ = client.clunk(ev_fid).await;
            handle_watcher_exit(stopped_intentionally, &armed_task, on_event.as_ref());
        });

        match ready_rx.recv_timeout(SYNC_WAIT_TIMEOUT) {
            Ok(Ok(())) => Some(LinuxRevocationGuard::new(
                armed,
                Box::new(SysFsRevocationDropHandle {
                    stop_tx,
                    #[cfg(target_os = "linux")]
                    _logind_guard: logind_guard,
                }),
            )),
            _ => None,
        }
    }

    fn create_overlay_controller(&self) -> Option<Box<dyn LinuxCompanionOverlay>> {
        let sec = self.fetch_security_status().ok()?;
        if sec.native_overlay_supported {
            return Some(Box::new(SysFsNativeOverlay::new(
                Arc::clone(&self.runtime),
                self.socket_dir.join(SOCK_SECURITY),
            )));
        }
        #[cfg(target_os = "linux")]
        if self.allow_host_fallbacks {
            return super::layer_shell::LayerShellOverlay::try_new()
                .map(|overlay| Box::new(overlay) as Box<dyn LinuxCompanionOverlay>);
        }
        None
    }
}

#[cfg(test)]
#[path = "sysfs_tests.rs"]
mod tests;

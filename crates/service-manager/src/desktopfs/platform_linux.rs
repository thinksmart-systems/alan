//! Linux `/mnt/sys/*` [`DesktopPlatform`] implementation (`LinuxSysFsDesktopPlatform`).
//!
//! Consumes `/srv/sys-{win,security,input}` strictly over `aP` Unix sockets (`ADR-0076`, OpenSpec
//! Task 2.1), preserving `nsh-agent/0.3` semantic preference in `DesktopFs` while seamlessly
//! upgrading from Step 2 `niri` (`Unverifiable`, `Unsupported` snapshot/virtual-seat) to
//! Steps 3–4 `alan-comp` (Privacy Shield per-window PNG snapshots, compositor-native overlay,
//! attested `SecureInputState`, and virtual-seat actuation with instant Takeover cancellation).

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use alan_ap::{ErrorCode, Fid, FileServer, ImportedFileServer, OpenMode};
use async_trait::async_trait;
use chrono::Utc;
use serde_json::{Value, json};
use tokio::io::BufReader;
use tokio::net::UnixStream;
use tokio::sync::Mutex;

use super::platform::DesktopPlatform;
use super::policy::normalize_app_key;
use super::types::{
    DesktopActionRequest, DesktopAppDriver, DesktopAppRecord, DesktopBackendError, DesktopBounds,
    DesktopCancelSignal, DesktopScreenCapture, DesktopSnapshot, DesktopWindowInfo,
    MAX_SCREEN_CAPTURE_BYTES, OverlayState, SecureInputState,
};
use crate::sysfs::{
    InputStatus, OverlayRuntimeState, SecurityStatus, SysDomain, SysInputAction, WindowMeta,
};

/// Environment variable overriding the `/mnt/sys/*` Unix socket directory.
pub const ENV_ALAN_SYSFS_DIR: &str = "ALAN_SYSFS_DIR";

const AP_IO_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_META_READ_BYTES: usize = 512 * 1024;
const MAX_WINDOWS_ENUMERATED: usize = 256;

/// Optional host-attached overlay sink used when the underlying compositor (e.g. `niri`)
/// delegates click-through overlay rendering to `Alan.app`'s `zwlr-layer-shell-v1` surface.
pub type LinuxOverlaySink = Arc<
    dyn Fn(&OverlayState) -> Pin<Box<dyn Future<Output = Result<(), DesktopBackendError>> + Send>>
        + Send
        + Sync,
>;

/// Resolve the default `/mnt/sys/*` socket directory (`ALAN_SYSFS_DIR` or `$XDG_RUNTIME_DIR/alan/sys`).
pub fn resolve_sysfs_socket_dir() -> Option<PathBuf> {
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

/// [`DesktopPlatform`] adapter talking to `/mnt/sys/{win,security,input}` over `aP` Unix sockets.
pub struct LinuxSysFsDesktopPlatform {
    socket_dir: PathBuf,
    overlay_sink: Option<LinuxOverlaySink>,
    window_id_map: Mutex<HashMap<u64, String>>,
    lease_seq: AtomicU64,
}

impl LinuxSysFsDesktopPlatform {
    /// Construct a platform adapter targeting an explicit `/mnt/sys/*` socket directory.
    pub fn from_socket_dir(socket_dir: PathBuf) -> Self {
        Self {
            socket_dir,
            overlay_sink: None,
            window_id_map: Mutex::new(HashMap::new()),
            lease_seq: AtomicU64::new(0),
        }
    }

    /// Attach a host overlay sink (for example `Alan.app`'s `zwlr-layer-shell-v1` fallback when
    /// running on `niri` where `/mnt/sys/security` reports `native_overlay_supported == false`).
    pub fn with_overlay_sink(mut self, sink: LinuxOverlaySink) -> Self {
        self.overlay_sink = Some(sink);
        self
    }

    /// Return a configured [`LinuxSysFsDesktopPlatform`] if the default `/mnt/sys/*` directory
    /// contains a live, accepting `sys-security.sock` Unix socket.
    pub fn try_default() -> Option<Self> {
        let dir = resolve_sysfs_socket_dir()?;
        let sec_sock = dir.join(SysDomain::Security.socket_filename());
        if !is_unix_socket(&sec_sock) || std::os::unix::net::UnixStream::connect(&sec_sock).is_err()
        {
            return None;
        }
        Some(Self::from_socket_dir(dir))
    }

    fn socket_path(&self, domain: SysDomain) -> PathBuf {
        self.socket_dir.join(domain.socket_filename())
    }

    async fn connect_domain(
        &self,
        domain: SysDomain,
    ) -> Result<
        ImportedFileServer<
            BufReader<tokio::net::unix::OwnedReadHalf>,
            tokio::net::unix::OwnedWriteHalf,
        >,
        DesktopBackendError,
    > {
        let path = self.socket_path(domain);
        let stream = tokio::time::timeout(AP_IO_TIMEOUT, UnixStream::connect(&path))
            .await
            .map_err(|_| {
                DesktopBackendError::new(
                    ErrorCode::Io,
                    format!("timed out connecting to {}", path.display()),
                )
            })?
            .map_err(|err| {
                DesktopBackendError::new(
                    ErrorCode::Io,
                    format!("failed connecting to {}: {err}", path.display()),
                )
            })?;
        let (r, w) = stream.into_split();
        Ok(ImportedFileServer::new(BufReader::new(r), w))
    }

    async fn read_domain_file(
        &self,
        domain: SysDomain,
        parts: &[&str],
        max_bytes: usize,
    ) -> Result<Vec<u8>, DesktopBackendError> {
        let client = self.connect_domain(domain).await?;
        ap_read_all(&client, parts, max_bytes)
            .await
            .map_err(|code| map_ap_error(code, domain, parts))
    }

    async fn write_domain_ctl(
        &self,
        domain: SysDomain,
        parts: &[&str],
        payload: &str,
    ) -> Result<(), DesktopBackendError> {
        let client = self.connect_domain(domain).await?;
        ap_write_ctl(&client, parts, payload)
            .await
            .map_err(|code| map_ap_error(code, domain, parts))
    }

    async fn fetch_window_metas(&self) -> Result<Vec<WindowMeta>, DesktopBackendError> {
        let client = self.connect_domain(SysDomain::Win).await?;
        let list_bytes = ap_read_all(&client, &["windows"], MAX_META_READ_BYTES)
            .await
            .map_err(|code| map_ap_error(code, SysDomain::Win, &["windows"]))?;
        let list_text = String::from_utf8(list_bytes).map_err(|err| {
            DesktopBackendError::new(ErrorCode::Io, format!("invalid UTF-8 window list: {err}"))
        })?;
        let mut metas = Vec::new();
        for win_id in list_text
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .take(MAX_WINDOWS_ENUMERATED)
        {
            match ap_read_all(
                &client,
                &["windows", win_id, "meta.json"],
                MAX_META_READ_BYTES,
            )
            .await
            {
                Ok(raw) => {
                    if let Ok(meta) = serde_json::from_slice::<WindowMeta>(&raw) {
                        metas.push(meta);
                    }
                }
                Err(ErrorCode::NotFound) => continue,
                Err(code) => {
                    return Err(map_ap_error(
                        code,
                        SysDomain::Win,
                        &["windows", win_id, "meta.json"],
                    ));
                }
            }
        }
        let mut map = self.window_id_map.lock().await;
        map.clear();
        for meta in &metas {
            map.insert(window_id_to_u64(&meta.id), meta.id.clone());
        }
        Ok(metas)
    }

    async fn fetch_security_status(&self) -> Result<SecurityStatus, DesktopBackendError> {
        let raw = self
            .read_domain_file(SysDomain::Security, &["status"], MAX_META_READ_BYTES)
            .await?;
        serde_json::from_slice(&raw).map_err(|err| {
            DesktopBackendError::new(
                ErrorCode::Io,
                format!("parse /mnt/sys/security/status: {err}"),
            )
        })
    }

    async fn fetch_input_status(&self) -> Result<InputStatus, DesktopBackendError> {
        let raw = self
            .read_domain_file(SysDomain::Input, &["status"], MAX_META_READ_BYTES)
            .await?;
        serde_json::from_slice(&raw).map_err(|err| {
            DesktopBackendError::new(ErrorCode::Io, format!("parse /mnt/sys/input/status: {err}"))
        })
    }
}

#[async_trait]
impl DesktopPlatform for LinuxSysFsDesktopPlatform {
    fn platform_name(&self) -> &'static str {
        "linux-sysfs"
    }

    fn supports_full_screen_capture(&self) -> bool {
        false
    }

    async fn list_apps(&self) -> Result<Vec<DesktopAppRecord>, DesktopBackendError> {
        let metas = self.fetch_window_metas().await?;
        let mut grouped: BTreeMap<String, DesktopAppRecord> = BTreeMap::new();
        for meta in metas {
            let app_id = if !meta.app_id.trim().is_empty() {
                meta.app_id.trim().to_string()
            } else {
                meta.id.clone()
            };
            let key = normalize_app_key(&app_id);
            let display_name = if !meta.title.trim().is_empty() {
                meta.title.trim().to_string()
            } else {
                app_id.clone()
            };
            grouped
                .entry(key)
                .and_modify(|record| {
                    record.active_window_count = record.active_window_count.saturating_add(1);
                    if record.pid.is_none() {
                        record.pid = meta.pid;
                    }
                })
                .or_insert_with(|| DesktopAppRecord {
                    id: app_id.clone(),
                    bundle_id: (!meta.app_id.trim().is_empty()).then_some(meta.app_id),
                    display_name,
                    pid: meta.pid,
                    driver: DesktopAppDriver::Accessibility,
                    nsh_protocol: None,
                    allowlisted: false,
                    sensitive_surface: None,
                    active_window_count: 1,
                });
        }
        Ok(grouped.into_values().collect())
    }

    async fn list_windows(&self) -> Result<Vec<DesktopWindowInfo>, DesktopBackendError> {
        let metas = self.fetch_window_metas().await?;
        let mut windows: Vec<DesktopWindowInfo> = metas
            .into_iter()
            .map(|meta| {
                let app_id = if !meta.app_id.trim().is_empty() {
                    meta.app_id.trim().to_string()
                } else {
                    meta.id.clone()
                };
                DesktopWindowInfo {
                    window_id: window_id_to_u64(&meta.id),
                    app_id: app_id.clone(),
                    bundle_id: (!meta.app_id.trim().is_empty()).then_some(meta.app_id),
                    app_name: app_id,
                    title: meta.title,
                    bounds: DesktopBounds {
                        x: meta.rect.x,
                        y: meta.rect.y,
                        width: meta.rect.width,
                        height: meta.rect.height,
                    },
                    focused: meta.focused,
                    visible: true,
                    driver: DesktopAppDriver::Accessibility,
                }
            })
            .collect();
        // Keep focused windows topmost in front-to-back z-order.
        windows.sort_by_key(|w| (!w.focused, w.window_id));
        Ok(windows)
    }

    async fn capture_screen(
        &self,
        window_id: Option<u64>,
    ) -> Result<DesktopScreenCapture, DesktopBackendError> {
        let Some(wid) = window_id else {
            return Err(DesktopBackendError::new(
                ErrorCode::Unsupported,
                "full-screen unredacted capture is unsupported over /mnt/sys/win; target an allowlisted window",
            ));
        };
        let cached = self.window_id_map.lock().await.get(&wid).cloned();
        let sysfs_id = match cached {
            Some(id) => id,
            None => {
                let _ = self.fetch_window_metas().await;
                self.window_id_map
                    .lock()
                    .await
                    .get(&wid)
                    .cloned()
                    .unwrap_or_else(|| format!("w-{wid}"))
            }
        };
        let bytes = self
            .read_domain_file(
                SysDomain::Win,
                &["windows", &sysfs_id, "snapshot.png"],
                MAX_SCREEN_CAPTURE_BYTES,
            )
            .await?;
        let (width, height) = parse_png_dimensions(&bytes);
        Ok(DesktopScreenCapture {
            format: "png".to_string(),
            mime_type: "image/png".to_string(),
            width,
            height,
            captured_at: Utc::now().to_rfc3339(),
            bytes,
        })
    }

    async fn accessibility_snapshot(
        &self,
        app: &DesktopAppRecord,
    ) -> Result<DesktopSnapshot, DesktopBackendError> {
        Err(DesktopBackendError::new(
            ErrorCode::Unsupported,
            format!(
                "native Accessibility tree snapshot for `{}` is unavailable on Linux /mnt/sys/*; use an nsh-agent/0.3 semantic bridge",
                app.id
            ),
        ))
    }

    async fn accessibility_act(
        &self,
        app: &DesktopAppRecord,
        request: &DesktopActionRequest,
        mut cancel: DesktopCancelSignal,
    ) -> Result<Value, DesktopBackendError> {
        if cancel.is_cancelled() {
            return Err(DesktopBackendError::new(
                ErrorCode::NoAccess,
                "desktop action cancelled by Takeover",
            ));
        }
        let input_status = self.fetch_input_status().await?;
        if !input_status.virtual_seat_supported {
            return Err(DesktopBackendError::new(
                ErrorCode::Unsupported,
                format!(
                    "virtual-seat actuation for `{}` is unsupported on compositor `{}` (requires alan-comp)",
                    app.id, input_status.compositor
                ),
            ));
        }
        let lease_id = format!(
            "desktopfs-{}",
            self.lease_seq.fetch_add(1, Ordering::AcqRel) + 1
        );
        self.write_domain_ctl(
            SysDomain::Input,
            &["ctl"],
            &format!("seat-acquire {lease_id}"),
        )
        .await?;

        let action = SysInputAction {
            lease_id: lease_id.clone(),
            kind: request.action.clone(),
            target: json!({
                "app_id": app.id,
                "target_ref": request.target_ref,
                "point": request.point,
                "window_id": request.window_id,
                "text": request.text,
                "value": request.value,
                "args": request.args,
            }),
        };
        let encoded = serde_json::to_string(&action).map_err(|err| {
            DesktopBackendError::new(ErrorCode::BadRequest, format!("encode input action: {err}"))
        })?;
        let act_line = format!("act {encoded}");

        let outcome = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                let _ = self.write_domain_ctl(SysDomain::Input, &["ctl"], "cancel-all").await;
                Err(DesktopBackendError::new(
                    ErrorCode::NoAccess,
                    "desktop action cancelled by Takeover",
                ))
            }
            res = self.write_domain_ctl(SysDomain::Input, &["ctl"], &act_line) => res,
        };

        let _ = self
            .write_domain_ctl(
                SysDomain::Input,
                &["ctl"],
                &format!("seat-release {lease_id}"),
            )
            .await;

        outcome?;
        Ok(json!({
            "backend": "linux-sysfs",
            "lease_id": lease_id,
            "action": request.action,
        }))
    }

    async fn secure_input_state(&self) -> Result<SecureInputState, DesktopBackendError> {
        let raw = self
            .read_domain_file(SysDomain::Security, &["secure_input"], 256)
            .await?;
        let text = std::str::from_utf8(&raw).map_err(|err| {
            DesktopBackendError::new(
                ErrorCode::Io,
                format!("invalid UTF-8 from /mnt/sys/security/secure_input: {err}"),
            )
        })?;
        Ok(match text.trim() {
            "inactive" => SecureInputState::Inactive,
            "active" => SecureInputState::Active,
            _ => SecureInputState::Unverifiable,
        })
    }

    async fn sync_overlay(&self, state: &OverlayState) -> Result<(), DesktopBackendError> {
        let sec = self.fetch_security_status().await?;
        if sec.native_overlay_supported {
            let line = if state.visible && state.click_through && !state.suspended_for_secure_input
            {
                let spec = OverlayRuntimeState {
                    visible: true,
                    click_through: true,
                    tier_label: "Tier 2".to_string(),
                    active_app_id: state.active_app_id.clone(),
                    active_action: state.active_action.clone(),
                    cursor_target: state.cursor_target.map(|p| (p.x, p.y)),
                    takeover_hint: String::new(),
                    generation: state.generation,
                };
                let encoded = serde_json::to_string(&spec).map_err(|err| {
                    DesktopBackendError::new(
                        ErrorCode::BadRequest,
                        format!("encode overlay spec: {err}"),
                    )
                })?;
                format!("overlay-show {encoded}")
            } else {
                "overlay-hide".to_string()
            };
            return self
                .write_domain_ctl(SysDomain::Security, &["ctl"], &line)
                .await;
        }

        if let Some(sink) = &self.overlay_sink {
            return sink(state).await;
        }
        if state.visible {
            return Err(DesktopBackendError::new(
                ErrorCode::Unsupported,
                "compositor does not support native /mnt/sys/security overlay and no host overlay renderer is attached",
            ));
        }
        Ok(())
    }

    async fn cancel_pending_actuation(&self) -> Result<(), DesktopBackendError> {
        self.write_domain_ctl(SysDomain::Input, &["ctl"], "cancel-all")
            .await
    }
}

async fn ap_read_all(
    client: &dyn FileServer,
    parts: &[&str],
    max_bytes: usize,
) -> Result<Vec<u8>, ErrorCode> {
    let fut = async {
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
    };
    tokio::time::timeout(AP_IO_TIMEOUT, fut)
        .await
        .map_err(|_| ErrorCode::Io)?
}

async fn ap_write_ctl(
    client: &dyn FileServer,
    parts: &[&str],
    payload: &str,
) -> Result<(), ErrorCode> {
    let fut = async {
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
    };
    tokio::time::timeout(AP_IO_TIMEOUT, fut)
        .await
        .map_err(|_| ErrorCode::Io)?
}

fn map_ap_error(code: ErrorCode, domain: SysDomain, parts: &[&str]) -> DesktopBackendError {
    DesktopBackendError::new(
        code,
        format!(
            "{}/{} failed with {code}",
            domain.mount_path(),
            parts.join("/")
        ),
    )
}

fn window_id_to_u64(raw: &str) -> u64 {
    if let Ok(parsed) = raw.strip_prefix("w-").unwrap_or(raw).parse::<u64>()
        && parsed != 0
    {
        return parsed;
    }
    // Deterministic non-zero FNV-1a fallback for non-numeric compositor window IDs.
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in raw.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash.max(1)
}

fn parse_png_dimensions(bytes: &[u8]) -> (u32, u32) {
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() >= 24 && &bytes[..8] == PNG_SIG && &bytes[12..16] == b"IHDR" {
        let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return (width, height);
    }
    (0, 0)
}

#[cfg(test)]
#[path = "platform_linux_tests.rs"]
mod tests;

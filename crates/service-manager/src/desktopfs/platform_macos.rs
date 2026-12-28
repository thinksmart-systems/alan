//! Isolated macOS Accessibility, ScreenCapture, and Secure Keyboard Input adapter.
//!
//! Strictly compiled under `#[cfg(target_os = "macos")]` with zero `unsafe` Rust code:
//! - App/window enumeration and `IsSecureEventInputEnabled()` run through JXA (`osascript -l JavaScript`)
//!   passing structured JSON via `argv` (never interpolating untrusted strings into script source).
//! - On-demand screenshots run through `/usr/sbin/screencapture -x -t png` (honoring macOS
//!   Screen Recording TCC automatically).
//! - Accessibility actuation respects macOS Accessibility TCC and races subprocess execution
//!   against [`DesktopCancelSignal`] with `kill_on_drop(true)` for instant Takeover halt.

use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use alan_ap::ErrorCode;
use async_trait::async_trait;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::process::Command;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::platform::DesktopPlatform;
use super::types::{
    COMPANION_OVERLAY_WINDOW_TITLE, DesktopActionRequest, DesktopAppDriver, DesktopAppRecord,
    DesktopBackendError, DesktopBounds, DesktopCancelSignal, DesktopScreenCapture, DesktopSnapshot,
    DesktopUiElement, DesktopWindowInfo, MAX_SCREEN_CAPTURE_BYTES, OverlayState, SecureInputState,
    TrustedOverlayWindow,
};

const MACOS_CMD_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_JXA_STDOUT_BYTES: usize = 2 * 1024 * 1024;
const MAX_JXA_STDERR_BYTES: usize = 64 * 1024;

async fn read_bounded_pipe<R>(pipe: Option<R>, max_bytes: usize) -> Vec<u8>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let Some(mut reader) = pipe else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match tokio::io::AsyncReadExt::read(&mut reader, &mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let remaining = max_bytes.saturating_sub(out.len());
                if remaining > 0 {
                    out.extend_from_slice(&buf[..n.min(remaining)]);
                }
            }
        }
    }
    out
}

const JXA_SECURE_INPUT: &str = r#"
ObjC.import('Carbon');
JSON.stringify({ secure: Boolean($.IsSecureEventInputEnabled()) });
"#;

const JXA_LIST_APPS: &str = r#"
ObjC.import('AppKit');
const apps = $.NSWorkspace.sharedWorkspace.runningApplications;
const out = [];
for (let i = 0; i < apps.count; i++) {
  const app = apps.objectAtIndex(i);
  if (app.activationPolicy !== $.NSApplicationActivationPolicyRegular) continue;
  const bundle = app.bundleIdentifier ? (ObjC.unwrap(app.bundleIdentifier) || null) : null;
  const name = app.localizedName ? (ObjC.unwrap(app.localizedName) || bundle || 'unknown') : (bundle || 'unknown');
  const id = bundle || String(name).toLowerCase().replace(/[^a-z0-9._-]+/g, '-');
  out.push({ id, bundle_id: bundle, display_name: String(name), pid: Number(app.processIdentifier) });
}
JSON.stringify(out);
"#;

const JXA_LIST_WINDOWS: &str = r#"
function isTrustedCompanionOverlay(w, req) {
  if (!req || req.overlay_owner_pid === null || req.overlay_owner_pid === undefined) return false;
  if (Number(w.kCGWindowOwnerPID || 0) !== Number(req.overlay_owner_pid)) return false;
  if (req.overlay_window_id !== null && req.overlay_window_id !== undefined) {
    return Number(w.kCGWindowNumber || 0) === Number(req.overlay_window_id);
  }
  return Number(w.kCGWindowLayer || 0) > 0 && String(w.kCGWindowName || '') === String(req.overlay_title || '');
}
function run(argv) {
  const req = argv && argv.length > 0 && argv[0] ? JSON.parse(argv[0]) : {};
  ObjC.import('CoreGraphics');
  ObjC.import('AppKit');
  const byPid = {};
  const running = $.NSWorkspace.sharedWorkspace.runningApplications;
  for (let i = 0; i < running.count; i++) {
    const a = running.objectAtIndex(i);
    const b = a.bundleIdentifier ? (ObjC.unwrap(a.bundleIdentifier) || null) : null;
    byPid[Number(a.processIdentifier)] = {
      bundle: b,
      active: Boolean(a.active),
    };
  }
  const cfArr = $.CGWindowListCopyWindowInfo(1 | 16, 0);
  const raw = cfArr ? (ObjC.deepUnwrap(ObjC.castRefToObject(cfArr)) || []) : [];
  const out = [];
  for (const w of raw) {
    // Keep layer >= 0 so elevated-layer auth/Touch ID modals (`SecurityAgent`,
    // `LocalAuthenticationUIAgent`) remain visible to sensitive-surface detection, while
    // skipping ONLY the trusted click-through Companion presence overlay window.
    if (Number(w.kCGWindowLayer || 0) < 0) continue;
    if (isTrustedCompanionOverlay(w, req)) continue;
    const b = w.kCGWindowBounds || {};
    const width = Math.max(0, Math.round(Number(b.Width || 0)));
    const height = Math.max(0, Math.round(Number(b.Height || 0)));
    if (width === 0 || height === 0) continue;
    const pid = Number(w.kCGWindowOwnerPID || 0);
    const info = byPid[pid] || { bundle: null, active: false };
    const owner = String(w.kCGWindowOwnerName || 'unknown');
    const appId = info.bundle || owner.toLowerCase().replace(/[^a-z0-9._-]+/g, '-');
    out.push({
      window_id: Number(w.kCGWindowNumber || 0),
      app_id: appId,
      bundle_id: info.bundle || null,
      app_name: owner,
      title: String(w.kCGWindowName || ''),
      bounds: {
        x: Math.round(Number(b.X || 0)),
        y: Math.round(Number(b.Y || 0)),
        width: width,
        height: height,
      },
      focused: Boolean(info.active),
      visible: Boolean(w.kCGWindowIsOnscreen !== false),
    });
  }
  return JSON.stringify(out);
}
"#;

const JXA_AX_SNAPSHOT: &str = r#"
function readBounds(obj) {
  try {
    const pos = obj.position();
    const sz = obj.size();
    if (pos && sz && pos.length >= 2 && sz.length >= 2) {
      const width = Math.max(0, Math.round(Number(sz[0] || 0)));
      const height = Math.max(0, Math.round(Number(sz[1] || 0)));
      if (width > 0 && height > 0) {
        return {
          x: Math.round(Number(pos[0] || 0)),
          y: Math.round(Number(pos[1] || 0)),
          width,
          height,
        };
      }
    }
  } catch (_) {}
  return null;
}
function run(argv) {
  const req = JSON.parse(argv[0]);
  const se = Application('System Events');
  const procs = se.applicationProcesses.whose({ unixId: req.pid })();
  if (!procs || procs.length === 0) {
    return JSON.stringify({ elements: [] });
  }
  const proc = procs[0];
  const elements = [];
  const wins = proc.windows();
  for (let w = 0; w < wins.length && elements.length < 64; w++) {
    const win = wins[w];
    let title = '';
    try { title = String(win.name() || ''); } catch (_) {}
    elements.push({
      ref_id: 'ax-win-' + w,
      role: 'AXWindow',
      label: title || null,
      enabled: true,
      focused: w === 0,
      bounds: readBounds(win),
      actions: ['focus'],
    });
    let ui = [];
    try { ui = win.uiElements(); } catch (_) {}
    for (let i = 0; i < ui.length && elements.length < 64; i++) {
      const el = ui[i];
      let role = 'AXUnknown';
      let label = null;
      let enabled = true;
      try { role = String(el.role() || 'AXUnknown'); } catch (_) {}
      try { label = el.title() || el.description() || el.name() || null; } catch (_) {}
      try { enabled = Boolean(el.enabled()); } catch (_) {}
      elements.push({
        ref_id: 'ax-win-' + w + '-el-' + i,
        role: role,
        label: label ? String(label) : null,
        enabled: enabled,
        focused: false,
        bounds: readBounds(el),
        actions: ['press'],
      });
    }
  }
  return JSON.stringify({ elements });
}
"#;

const JXA_AX_ACT: &str = r#"
function isTrustedCompanionOverlay(w, req) {
  if (!req || req.overlay_owner_pid === null || req.overlay_owner_pid === undefined) return false;
  if (Number(w.kCGWindowOwnerPID || 0) !== Number(req.overlay_owner_pid)) return false;
  if (req.overlay_window_id !== null && req.overlay_window_id !== undefined) {
    return Number(w.kCGWindowNumber || 0) === Number(req.overlay_window_id);
  }
  return Number(w.kCGWindowLayer || 0) > 0 && String(w.kCGWindowName || '') === String(req.overlay_title || '');
}
function isElevatedSensitiveSystemWindow(w) {
  const owner = String(w.kCGWindowOwnerName || '').toLowerCase();
  return owner === 'securityagent' || owner === 'localauthenticationuiagent' || owner === 'coreservicesuiagent' || owner === 'coreauthentication';
}
function assertSafeToActuate(proc, req, requireFrontmost) {
  ObjC.import('Carbon');
  ObjC.import('CoreGraphics');
  if ($.IsSecureEventInputEnabled()) {
    throw new Error('blocked: OS secure input is active');
  }
  const cfArr = $.CGWindowListCopyWindowInfo(1 | 16, 0);
  const rawWins = cfArr ? (ObjC.deepUnwrap(ObjC.castRefToObject(cfArr)) || []) : [];
  for (const w of rawWins) {
    if (Number(w.kCGWindowLayer || 0) < 0 || w.kCGWindowIsOnscreen === false) continue;
    if (isTrustedCompanionOverlay(w, req)) continue;
    if (isElevatedSensitiveSystemWindow(w)) {
      throw new Error('blocked: sensitive system authentication window is visible: ' + String(w.kCGWindowOwnerName || ''));
    }
  }
  if (requireFrontmost && !proc.frontmost()) {
    throw new Error('blocked: target application lost frontmost focus before input dispatch');
  }
  return rawWins;
}
function run(argv) {
  const req = JSON.parse(argv[0]);
  const se = Application('System Events');
  const procs = se.applicationProcesses.whose({ unixId: req.pid })();
  if (!procs || procs.length === 0) {
    throw new Error('target application process not found');
  }
  const proc = procs[0];
  if (req.action === 'focus') {
    assertSafeToActuate(proc, req, false);
    proc.frontmost = true;
    if (typeof req.target_ref === 'string') {
      const m = /^ax-win-(\d+)$/.exec(req.target_ref);
      if (!m) {
        throw new Error('invalid AX window target_ref: ' + req.target_ref);
      }
      const winIdx = Number(m[1]);
      const wins = proc.windows();
      if (!wins || winIdx >= wins.length) {
        throw new Error('target AX window not found: ' + req.target_ref);
      }
      try { wins[winIdx].actions.byName('AXRaise').perform(); } catch (_) {}
    }
    return JSON.stringify({ ok: true, action: 'focus', target_ref: req.target_ref || null });
  }
  if (req.action === 'type_text' && typeof req.text === 'string') {
    proc.frontmost = true;
    assertSafeToActuate(proc, req, true);
    se.keystroke(req.text);
    return JSON.stringify({ ok: true, action: 'type_text' });
  }
  if ((req.action === 'press' || req.action === 'click') && typeof req.target_ref === 'string') {
    const m = /^ax-win-(\d+)-el-(\d+)$/.exec(req.target_ref);
    if (!m) {
      throw new Error('invalid AX element target_ref: ' + req.target_ref);
    }
    const winIdx = Number(m[1]);
    const elIdx = Number(m[2]);
    proc.frontmost = true;
    assertSafeToActuate(proc, req, true);
    const wins = proc.windows();
    if (!wins || winIdx >= wins.length) {
      throw new Error('target AX window not found: ' + req.target_ref);
    }
    const ui = wins[winIdx].uiElements();
    if (!ui || elIdx >= ui.length) {
      throw new Error('target AX element not found: ' + req.target_ref);
    }
    const el = ui[elIdx];
    try {
      el.actions.byName('AXPress').perform();
    } catch (_) {
      el.click();
    }
    return JSON.stringify({ ok: true, action: req.action, target_ref: req.target_ref });
  }
  if ((req.action === 'click' || req.action === 'press') && req.point) {
    proc.frontmost = true;
    const wins = proc.windows();
    if (!wins || wins.length === 0) {
      throw new Error('target application has no visible window');
    }
    // Atomically verify secure input, sensitive system windows, frontmost focus, and live
    // front-to-back hit test immediately before clicking so no floating/auth window intercepts.
    const rawWins = assertSafeToActuate(proc, req, true);
    let topmostPid = null;
    let topmostWindowId = null;
    for (const w of rawWins) {
      if (Number(w.kCGWindowLayer || 0) < 0) continue;
      if (w.kCGWindowIsOnscreen === false) continue;
      if (isTrustedCompanionOverlay(w, req)) continue;
      const b = w.kCGWindowBounds || {};
      const x = Number(b.X || 0);
      const y = Number(b.Y || 0);
      const width = Number(b.Width || 0);
      const height = Number(b.Height || 0);
      if (width <= 0 || height <= 0) continue;
      if (
        req.point.x >= x &&
        req.point.x < x + width &&
        req.point.y >= y &&
        req.point.y < y + height
      ) {
        topmostPid = Number(w.kCGWindowOwnerPID || 0);
        topmostWindowId = Number(w.kCGWindowNumber || 0);
        break;
      }
    }
    if (topmostPid !== req.pid) {
      throw new Error(
        'coordinate click blocked: topmost onscreen window at point belongs to another process'
      );
    }
    if (req.window_id !== null && req.window_id !== undefined && topmostWindowId !== Number(req.window_id)) {
      throw new Error(
        'coordinate click blocked: topmost onscreen window does not match requested window_id'
      );
    }
    se.click({ at: [req.point.x, req.point.y] });
    return JSON.stringify({ ok: true, action: req.action });
  }
  throw new Error('unsupported macOS Accessibility action: ' + req.action);
}
"#;

/// Async future returned by [`OverlaySyncSink`] once the native overlay host has confirmed
/// (or rejected) rendering the requested [`OverlayState`].
pub type OverlaySyncFuture =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), DesktopBackendError>> + Send>>;

/// Callback invoked whenever `DesktopFs` updates click-through visible presence overlay state
/// on macOS (for example, connected to `Alan.app`'s native click-through overlay host).
///
/// When `state.visible` is true, the sink MUST confirm that the native click-through overlay
/// window is actually displayed on screen before returning `Ok(())`, failing closed with
/// [`ErrorCode::NoAccess`] otherwise.
pub type OverlaySyncSink = Arc<dyn Fn(&OverlayState) -> OverlaySyncFuture + Send + Sync>;

/// Isolated macOS desktop platform adapter (Accessibility + `screencapture` + Secure Input).
#[derive(Clone)]
pub struct MacOsDesktopPlatform {
    /// Serializes focus-dependent native Accessibility actions across applications so
    /// concurrent `aP` requests cannot interleave `frontmost = true` and `keystroke`/`click`.
    actuation_gate: Arc<Semaphore>,
    /// Optional connected click-through presence overlay renderer sink (e.g. `Alan.app` bridge).
    overlay_sink: Option<OverlaySyncSink>,
    /// Shared identity of the active click-through Companion presence overlay window so
    /// `CGWindowListCopyWindowInfo` hit tests exclude ONLY that overlay window.
    trusted_overlay: Arc<std::sync::Mutex<Option<TrustedOverlayWindow>>>,
}

impl std::fmt::Debug for MacOsDesktopPlatform {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MacOsDesktopPlatform")
            .field("overlay_connected", &self.overlay_sink.is_some())
            .finish()
    }
}

impl Default for MacOsDesktopPlatform {
    fn default() -> Self {
        Self::new()
    }
}

impl MacOsDesktopPlatform {
    /// Construct a new [`MacOsDesktopPlatform`] with no overlay host attached (fails closed
    /// on visible overlay activation until a presence overlay host connects).
    pub fn new() -> Self {
        Self {
            actuation_gate: Arc::new(Semaphore::new(1)),
            overlay_sink: None,
            trusted_overlay: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    /// Construct a [`MacOsDesktopPlatform`] connected to a live click-through presence overlay
    /// host sink (such as `Alan.app`'s companion bridge).
    pub fn with_overlay_sink(sink: OverlaySyncSink) -> Self {
        Self::with_overlay_host(sink, Arc::new(std::sync::Mutex::new(None)))
    }

    /// Construct a [`MacOsDesktopPlatform`] connected to a live click-through presence overlay
    /// host sink and shared [`TrustedOverlayWindow`] tracker.
    pub fn with_overlay_host(
        sink: OverlaySyncSink,
        trusted_overlay: Arc<std::sync::Mutex<Option<TrustedOverlayWindow>>>,
    ) -> Self {
        Self {
            actuation_gate: Arc::new(Semaphore::new(1)),
            overlay_sink: Some(sink),
            trusted_overlay,
        }
    }

    fn current_trusted_overlay(&self) -> Option<TrustedOverlayWindow> {
        self.trusted_overlay
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    async fn acquire_actuation_permit(
        &self,
        cancel: &mut DesktopCancelSignal,
    ) -> Result<OwnedSemaphorePermit, DesktopBackendError> {
        if cancel.is_cancelled() {
            return Err(DesktopBackendError::new(
                ErrorCode::NoAccess,
                "macOS Accessibility action cancelled before acquiring focus lock",
            ));
        }
        let permit = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                return Err(DesktopBackendError::new(
                    ErrorCode::NoAccess,
                    "macOS Accessibility action cancelled while queued for focus lock",
                ));
            }
            acquired = Arc::clone(&self.actuation_gate).acquire_owned() => {
                acquired.map_err(|_| DesktopBackendError::new(
                    ErrorCode::Io,
                    "macOS Accessibility focus lock closed",
                ))?
            }
        };
        if cancel.is_cancelled() {
            return Err(DesktopBackendError::new(
                ErrorCode::NoAccess,
                "macOS Accessibility action cancelled by Takeover",
            ));
        }
        Ok(permit)
    }

    async fn run_jxa(
        &self,
        script: &str,
        arg_json: Option<&str>,
        mut cancel: DesktopCancelSignal,
    ) -> Result<String, DesktopBackendError> {
        if cancel.is_cancelled() {
            return Err(DesktopBackendError::new(
                ErrorCode::NoAccess,
                "macOS desktop operation cancelled by Takeover",
            ));
        }
        let mut cmd = Command::new("/usr/bin/osascript");
        cmd.arg("-l")
            .arg("JavaScript")
            .arg("-e")
            .arg(script)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(arg) = arg_json {
            cmd.arg(arg);
        }
        let mut child = cmd.spawn().map_err(|err| {
            DesktopBackendError::new(ErrorCode::Io, format!("spawn osascript: {err}"))
        })?;
        let stdout_task =
            tokio::spawn(read_bounded_pipe(child.stdout.take(), MAX_JXA_STDOUT_BYTES));
        let stderr_task =
            tokio::spawn(read_bounded_pipe(child.stderr.take(), MAX_JXA_STDERR_BYTES));
        let status_res = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                let _ = child.kill().await;
                stdout_task.abort();
                stderr_task.abort();
                return Err(DesktopBackendError::new(
                    ErrorCode::NoAccess,
                    "macOS Accessibility operation interrupted immediately by Takeover",
                ));
            }
            timed = tokio::time::timeout(MACOS_CMD_TIMEOUT, child.wait()) => {
                match timed {
                    Ok(res) => res,
                    Err(_) => {
                        let _ = child.kill().await;
                        stdout_task.abort();
                        stderr_task.abort();
                        return Err(DesktopBackendError::new(
                            ErrorCode::Io,
                            "macOS desktop command timed out",
                        ));
                    }
                }
            }
        };
        let status = status_res.map_err(|err| {
            DesktopBackendError::new(ErrorCode::Io, format!("wait osascript: {err}"))
        })?;
        let stdout_bytes = stdout_task.await.unwrap_or_default();
        let stderr_bytes = stderr_task.await.unwrap_or_default();
        if !status.success() {
            let stderr = String::from_utf8_lossy(&stderr_bytes);
            let code = if stderr.contains("not allowed assistive access")
                || stderr.contains("Not authorized")
                || stderr.contains("blocked:")
                || stderr.contains("-1743")
                || stderr.contains("-25211")
            {
                ErrorCode::NoAccess
            } else {
                ErrorCode::Io
            };
            return Err(DesktopBackendError::new(
                code,
                format!("macOS desktop command failed: {}", stderr.trim()),
            ));
        }
        String::from_utf8(stdout_bytes).map_err(|err| {
            DesktopBackendError::new(
                ErrorCode::Io,
                format!("invalid UTF-8 from osascript: {err}"),
            )
        })
    }
}

#[derive(Deserialize)]
struct RawMacApp {
    id: String,
    #[serde(default)]
    bundle_id: Option<String>,
    display_name: String,
    pid: u32,
}

#[derive(Deserialize)]
struct RawMacWindow {
    window_id: u64,
    app_id: String,
    #[serde(default)]
    bundle_id: Option<String>,
    app_name: String,
    #[serde(default)]
    title: String,
    bounds: DesktopBounds,
    #[serde(default)]
    focused: bool,
    #[serde(default)]
    visible: bool,
}

#[derive(Deserialize)]
struct RawSecureInput {
    secure: bool,
}

#[derive(Deserialize)]
struct RawAxSnapshot {
    elements: Vec<DesktopUiElement>,
}

fn parse_png_dimensions(bytes: &[u8]) -> (u32, u32) {
    // Standard PNG signature (8 bytes) + IHDR length (4) + "IHDR" (4) + width (4) + height (4).
    if bytes.len() >= 24 && bytes[0..8] == [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a] {
        let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return (width, height);
    }
    (0, 0)
}

#[async_trait]
impl DesktopPlatform for MacOsDesktopPlatform {
    fn platform_name(&self) -> &'static str {
        "macos"
    }

    async fn list_apps(&self) -> Result<Vec<DesktopAppRecord>, DesktopBackendError> {
        let raw = self
            .run_jxa(JXA_LIST_APPS, None, DesktopCancelSignal::never())
            .await?;
        let parsed: Vec<RawMacApp> = serde_json::from_str(raw.trim()).map_err(|err| {
            DesktopBackendError::new(ErrorCode::Io, format!("parse macOS app list: {err}"))
        })?;
        Ok(parsed
            .into_iter()
            .map(|app| DesktopAppRecord {
                id: app.id,
                bundle_id: app.bundle_id,
                display_name: app.display_name,
                pid: Some(app.pid),
                driver: DesktopAppDriver::Accessibility,
                nsh_protocol: None,
                allowlisted: false,
                sensitive_surface: None,
                active_window_count: 0,
            })
            .collect())
    }

    async fn list_windows(&self) -> Result<Vec<DesktopWindowInfo>, DesktopBackendError> {
        let trusted = self.current_trusted_overlay();
        let arg = json!({
            "overlay_owner_pid": trusted.as_ref().and_then(|t| t.owner_pid),
            "overlay_window_id": trusted.as_ref().and_then(|t| t.window_id),
            "overlay_title": COMPANION_OVERLAY_WINDOW_TITLE,
        })
        .to_string();
        let raw = self
            .run_jxa(JXA_LIST_WINDOWS, Some(&arg), DesktopCancelSignal::never())
            .await?;
        let parsed: Vec<RawMacWindow> = serde_json::from_str(raw.trim()).map_err(|err| {
            DesktopBackendError::new(ErrorCode::Io, format!("parse macOS window list: {err}"))
        })?;
        Ok(parsed
            .into_iter()
            .map(|w| DesktopWindowInfo {
                window_id: w.window_id,
                app_id: w.app_id,
                bundle_id: w.bundle_id,
                app_name: w.app_name,
                title: w.title,
                bounds: w.bounds,
                focused: w.focused,
                visible: w.visible,
                driver: DesktopAppDriver::Accessibility,
            })
            .collect())
    }

    async fn capture_screen(
        &self,
        window_id: Option<u64>,
    ) -> Result<DesktopScreenCapture, DesktopBackendError> {
        let temp = tempfile::Builder::new()
            .prefix("alan-desktop-screen-")
            .suffix(".png")
            .tempfile()
            .map_err(|err| {
                DesktopBackendError::new(
                    ErrorCode::Io,
                    format!("create temporary screenshot file: {err}"),
                )
            })?;
        let path = temp.path().to_path_buf();
        let mut cmd = Command::new("/usr/sbin/screencapture");
        if let Some(wid) = window_id {
            // `-l<windowid>` captures only the authorized window's backing store;
            // `-o` omits surrounding drop-shadow pixels.
            cmd.args(["-x", "-o", "-t", "png", &format!("-l{wid}")]);
        } else {
            cmd.args(["-x", "-t", "png"]);
        }
        let output = tokio::time::timeout(
            MACOS_CMD_TIMEOUT,
            cmd.arg(&path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .output(),
        )
        .await
        .map_err(|_| DesktopBackendError::new(ErrorCode::Io, "screencapture timed out"))?
        .map_err(|err| {
            DesktopBackendError::new(ErrorCode::Io, format!("spawn screencapture: {err}"))
        })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(DesktopBackendError::new(
                ErrorCode::NoAccess,
                format!("screencapture denied or failed: {}", stderr.trim()),
            ));
        }
        let bytes = tokio::fs::read(&path).await.map_err(|err| {
            DesktopBackendError::new(ErrorCode::Io, format!("read captured PNG: {err}"))
        })?;
        drop(temp);
        if bytes.is_empty() || bytes.len() > MAX_SCREEN_CAPTURE_BYTES {
            return Err(DesktopBackendError::new(
                ErrorCode::Io,
                format!(
                    "captured screenshot size out of bounds ({} bytes)",
                    bytes.len()
                ),
            ));
        }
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
        let pid = app.pid.ok_or_else(|| {
            DesktopBackendError::new(
                ErrorCode::NotFound,
                format!("application `{}` has no active PID", app.id),
            )
        })?;
        let arg = json!({ "pid": pid }).to_string();
        let raw = self
            .run_jxa(JXA_AX_SNAPSHOT, Some(&arg), DesktopCancelSignal::never())
            .await?;
        let parsed: RawAxSnapshot = serde_json::from_str(raw.trim()).map_err(|err| {
            DesktopBackendError::new(ErrorCode::Io, format!("parse Accessibility tree: {err}"))
        })?;
        Ok(DesktopSnapshot {
            app_id: app.id.clone(),
            driver: DesktopAppDriver::Accessibility,
            protocol: None,
            captured_at: Utc::now().to_rfc3339(),
            revision: 1,
            windows: Vec::new(),
            elements: parsed.elements,
            nsh_snapshot: None,
        })
    }

    async fn accessibility_act(
        &self,
        app: &DesktopAppRecord,
        request: &DesktopActionRequest,
        mut cancel: DesktopCancelSignal,
    ) -> Result<Value, DesktopBackendError> {
        let pid = app.pid.ok_or_else(|| {
            DesktopBackendError::new(
                ErrorCode::NotFound,
                format!("application `{}` has no active PID", app.id),
            )
        })?;
        // JXA `type_text` / `focus` / ref-based actions cannot enforce a CoreGraphics `window_id`
        // directly; reject non-coordinate requests naming `window_id` fail-closed instead of
        // silently dispatching input to whichever window happens to be frontmost.
        if request.window_id.is_some() && request.point.is_none() {
            return Err(DesktopBackendError::new(
                ErrorCode::Unsupported,
                format!(
                    "macOS Accessibility action `{}` cannot enforce window_id without coordinates; omit window_id after focusing the desired window or use an nsh-agent/0.3 bridge",
                    request.action
                ),
            ));
        }
        let _permit = self.acquire_actuation_permit(&mut cancel).await?;
        let trusted = self.current_trusted_overlay();
        let arg = json!({
            "pid": pid,
            "action": request.action,
            "text": request.text,
            "point": request.point,
            "target_ref": request.target_ref,
            "window_id": request.window_id,
            "overlay_owner_pid": trusted.as_ref().and_then(|t| t.owner_pid),
            "overlay_window_id": trusted.as_ref().and_then(|t| t.window_id),
            "overlay_title": COMPANION_OVERLAY_WINDOW_TITLE,
        })
        .to_string();
        let raw = self.run_jxa(JXA_AX_ACT, Some(&arg), cancel).await?;
        serde_json::from_str(raw.trim()).map_err(|err| {
            DesktopBackendError::new(ErrorCode::Io, format!("parse Accessibility result: {err}"))
        })
    }

    async fn secure_input_state(&self) -> Result<SecureInputState, DesktopBackendError> {
        let raw = self
            .run_jxa(JXA_SECURE_INPUT, None, DesktopCancelSignal::never())
            .await?;
        let parsed: RawSecureInput = serde_json::from_str(raw.trim()).map_err(|err| {
            DesktopBackendError::new(ErrorCode::Io, format!("parse secure-input probe: {err}"))
        })?;
        Ok(SecureInputState::from_attested_active(parsed.secure))
    }

    async fn sync_overlay(&self, state: &OverlayState) -> Result<(), DesktopBackendError> {
        if let Some(sink) = &self.overlay_sink {
            return sink(state).await;
        }
        if state.visible {
            return Err(DesktopBackendError::new(
                ErrorCode::NoAccess,
                "visible presence overlay renderer is not connected: attach a presence overlay host (such as Alan.app) before enabling desktop actuation",
            ));
        }
        tracing::debug!(
            enabled = state.enabled,
            visible = state.visible,
            click_through = state.click_through,
            suspended_for_secure_input = state.suspended_for_secure_input,
            active_app = ?state.active_app_id,
            "desktopfs overlay hidden"
        );
        Ok(())
    }

    async fn cancel_pending_actuation(&self) -> Result<(), DesktopBackendError> {
        tracing::info!("desktopfs macOS adapter cancelled pending actuation on Takeover");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn macos_jxa_ax_scripts_parse_cleanly_and_align_target_refs() {
        // Verify both JXA scripts compile cleanly under the real macOS JavaScriptCore engine
        // without requiring Accessibility TCC permissions.
        let platform = MacOsDesktopPlatform::new();
        for (name, script) in [
            ("JXA_LIST_WINDOWS", JXA_LIST_WINDOWS),
            ("JXA_AX_SNAPSHOT", JXA_AX_SNAPSHOT),
            ("JXA_AX_ACT", JXA_AX_ACT),
        ] {
            let validator = "function run(argv) { new Function(argv[0]); return 'ok'; }";
            let out = platform
                .run_jxa(validator, Some(script), DesktopCancelSignal::never())
                .await
                .unwrap_or_else(|err| panic!("{name} failed JXA syntax parse: {err}"));
            assert_eq!(out.trim(), "ok");
        }
        // Verify `isTrustedCompanionOverlay` skips ONLY the trusted Companion overlay window
        // while preserving occlusion checks for Alan.app's normal windows and unrelated apps.
        let overlay_test_harness = format!(
            "{JXA_AX_ACT}\nfunction run() {{\n\
             const reqExact = {{ overlay_owner_pid: 4242, overlay_window_id: 9001, overlay_title: '{COMPANION_OVERLAY_WINDOW_TITLE}' }};\n\
             const reqFallback = {{ overlay_owner_pid: 4242, overlay_window_id: null, overlay_title: '{COMPANION_OVERLAY_WINDOW_TITLE}' }};\n\
             return JSON.stringify({{\n\
               exact_match: isTrustedCompanionOverlay({{ kCGWindowOwnerPID: 4242, kCGWindowNumber: 9001, kCGWindowLayer: 26, kCGWindowName: '' }}, reqExact),\n\
               same_pid_other_win: isTrustedCompanionOverlay({{ kCGWindowOwnerPID: 4242, kCGWindowNumber: 9002, kCGWindowLayer: 0, kCGWindowName: 'Alan' }}, reqExact),\n\
               other_pid_same_wid: isTrustedCompanionOverlay({{ kCGWindowOwnerPID: 9999, kCGWindowNumber: 9001, kCGWindowLayer: 26, kCGWindowName: '{COMPANION_OVERLAY_WINDOW_TITLE}' }}, reqExact),\n\
               fallback_elevated: isTrustedCompanionOverlay({{ kCGWindowOwnerPID: 4242, kCGWindowNumber: 9001, kCGWindowLayer: 26, kCGWindowName: '{COMPANION_OVERLAY_WINDOW_TITLE}' }}, reqFallback),\n\
               fallback_layer0_rejected: isTrustedCompanionOverlay({{ kCGWindowOwnerPID: 4242, kCGWindowNumber: 9002, kCGWindowLayer: 0, kCGWindowName: '{COMPANION_OVERLAY_WINDOW_TITLE}' }}, reqFallback),\n\
               no_overlay_rejected: isTrustedCompanionOverlay({{ kCGWindowOwnerPID: 4242, kCGWindowNumber: 9001, kCGWindowLayer: 26, kCGWindowName: '{COMPANION_OVERLAY_WINDOW_TITLE}' }}, {{}}),\n\
             }});\n\
             }}"
        );
        let probe = platform
            .run_jxa(&overlay_test_harness, None, DesktopCancelSignal::never())
            .await
            .expect("evaluate JXA overlay filter");
        let parsed: Value = serde_json::from_str(probe.trim()).expect("parse overlay filter probe");
        assert_eq!(parsed["exact_match"], json!(true));
        assert_eq!(parsed["same_pid_other_win"], json!(false));
        assert_eq!(parsed["other_pid_same_wid"], json!(false));
        assert_eq!(parsed["fallback_elevated"], json!(true));
        assert_eq!(parsed["fallback_layer0_rejected"], json!(false));
        assert_eq!(parsed["no_overlay_rejected"], json!(false));
        assert!(JXA_AX_SNAPSHOT.contains("'ax-win-' + w + '-el-' + i"));
        assert!(JXA_AX_SNAPSHOT.contains("bounds: readBounds(el)"));
        assert!(JXA_AX_ACT.contains("/^ax-win-(\\d+)-el-(\\d+)$/"));
        assert!(JXA_AX_ACT.contains("AXPress"));
        assert!(JXA_AX_ACT.contains("AXRaise"));
        assert!(JXA_AX_ACT.contains("CGWindowListCopyWindowInfo"));
        assert!(JXA_AX_ACT.contains("kCGWindowOwnerPID"));
        assert!(JXA_AX_ACT.contains("kCGWindowNumber"));
        assert!(JXA_AX_ACT.contains("IsSecureEventInputEnabled"));
        assert!(JXA_AX_ACT.contains("proc.frontmost()"));
        assert!(JXA_AX_ACT.contains("isElevatedSensitiveSystemWindow"));
        assert!(JXA_AX_ACT.contains("securityagent"));
        assert!(JXA_AX_ACT.contains("localauthenticationuiagent"));
        assert!(JXA_AX_ACT.contains("coreservicesuiagent"));
    }

    #[tokio::test]
    async fn macos_accessibility_rejects_window_targeted_text_input_fail_closed() {
        let platform = MacOsDesktopPlatform::new();
        let app = DesktopAppRecord {
            id: "com.apple.TextEdit".to_string(),
            bundle_id: Some("com.apple.TextEdit".to_string()),
            display_name: "TextEdit".to_string(),
            pid: Some(4242),
            driver: DesktopAppDriver::Accessibility,
            nsh_protocol: None,
            allowlisted: true,
            sensitive_surface: None,
            active_window_count: 2,
        };
        let req = DesktopActionRequest {
            action: "type_text".to_string(),
            target_ref: None,
            text: Some("hello".to_string()),
            value: None,
            args: Vec::new(),
            steps: Vec::new(),
            point: None,
            window_id: Some(901),
            human_yield_approval_id: None,
            human_yield_approval_ids: Vec::new(),
            reason: None,
        };
        let err = platform
            .accessibility_act(&app, &req, DesktopCancelSignal::never())
            .await
            .expect_err("window_id on macOS type_text must fail closed");
        assert_eq!(err.code, ErrorCode::Unsupported);
    }

    #[tokio::test]
    async fn macos_actuation_gate_serializes_concurrent_actions_and_honors_queued_cancellation() {
        use super::super::types::TakeoverController;

        let platform = MacOsDesktopPlatform::new();
        let takeover = TakeoverController::new();

        // Hold the focus-serialization permit as if action A is actively executing.
        let mut sig_a = takeover.begin_signal().unwrap();
        let permit_a = platform.acquire_actuation_permit(&mut sig_a).await.unwrap();

        // Action B queues behind action A and must cancel immediately if Takeover fires.
        let platform_b = platform.clone();
        let mut sig_b = takeover.begin_signal().unwrap();
        let queued_b =
            tokio::spawn(async move { platform_b.acquire_actuation_permit(&mut sig_b).await });
        tokio::task::yield_now().await;
        assert!(!queued_b.is_finished(), "B must wait while A holds permit");

        takeover.trigger("hotkey while B queued");
        let err = tokio::time::timeout(Duration::from_secs(2), queued_b)
            .await
            .expect("queued B cancelled promptly")
            .expect("task joined")
            .expect_err("queued B must fail closed on Takeover");
        assert_eq!(err.code, ErrorCode::NoAccess);

        // Once Takeover is released and A releases its permit, a subsequent action C acquires cleanly.
        takeover.release();
        drop(permit_a);
        let mut sig_c = takeover.begin_signal().unwrap();
        let _permit_c = platform
            .acquire_actuation_permit(&mut sig_c)
            .await
            .expect("C acquires permit after A drops");
    }

    #[tokio::test]
    async fn macos_sync_overlay_fails_closed_when_visible_without_renderer() {
        let platform = MacOsDesktopPlatform::new();
        let hidden = OverlayState::default();
        assert!(platform.sync_overlay(&hidden).await.is_ok());

        let visible = OverlayState {
            visible: true,
            ..OverlayState::default()
        };
        let err = platform
            .sync_overlay(&visible)
            .await
            .expect_err("visible overlay without connected renderer must fail closed");
        assert_eq!(err.code, ErrorCode::NoAccess);

        // Connected overlay host sink receives visible updates and propagates fail-closed errors.
        let seen = Arc::new(std::sync::Mutex::new(Vec::<bool>::new()));
        let seen_clone = Arc::clone(&seen);
        let connected = MacOsDesktopPlatform::with_overlay_sink(Arc::new(move |state| {
            let visible = state.visible;
            let seen_clone = Arc::clone(&seen_clone);
            Box::pin(async move {
                seen_clone.lock().unwrap().push(visible);
                Ok(())
            })
        }));
        connected
            .sync_overlay(&visible)
            .await
            .expect("connected overlay host accepts visible state");
        connected
            .sync_overlay(&hidden)
            .await
            .expect("connected overlay host accepts hidden state");
        assert_eq!(*seen.lock().unwrap(), vec![true, false]);
    }
}

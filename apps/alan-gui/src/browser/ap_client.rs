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
        BrowserOp::Ctl { .. } | BrowserOp::Act { .. } => BrowserUpdate::OpResult {
            key,
            request_id,
            ok: false,
            message,
            blocked_by_takeover: false,
        },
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

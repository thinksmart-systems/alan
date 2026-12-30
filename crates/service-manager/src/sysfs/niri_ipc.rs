//! Wire-level `$NIRI_SOCKET` line-delimited JSON IPC helpers and reply parsers.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use alan_ap::ErrorCode;
use serde_json::Value;
#[cfg(unix)]
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
#[cfg(unix)]
use tokio::net::UnixStream;
use tokio::sync::watch;

use super::niri::NiriCompositorBackend;
use super::{DisplayOutputMeta, PrivacyShieldMode, WindowMeta, WindowRect};

const NIRI_IPC_TIMEOUT: Duration = Duration::from_secs(2);
const NIRI_MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

pub(super) fn parse_niri_window_id(id: &str) -> Result<u64, ErrorCode> {
    let raw = id.strip_prefix("w-").unwrap_or(id);
    raw.parse::<u64>().map_err(|_| ErrorCode::BadRequest)
}

/// Encode a `/mnt/sys/display/ctl` mode string (`auto`, `WxH`, or `WxH@Hz`) into upstream
/// `niri_ipc::ModeToSet` JSON (`"Automatic"` or `{"Specific":{"width":..,"height":..,"refresh":..}}`).
pub(super) fn parse_niri_mode_to_set(mode: &str) -> Result<Value, ErrorCode> {
    if mode.eq_ignore_ascii_case("auto") || mode.eq_ignore_ascii_case("automatic") {
        return Ok(serde_json::json!("Automatic"));
    }
    let (dims, refresh_raw) = match mode.split_once('@') {
        Some((d, r)) => (d, Some(r)),
        None => (mode, None),
    };
    let (w_raw, h_raw) = dims.split_once('x').ok_or(ErrorCode::BadRequest)?;
    let width = w_raw.parse::<u16>().map_err(|_| ErrorCode::BadRequest)?;
    let height = h_raw.parse::<u16>().map_err(|_| ErrorCode::BadRequest)?;
    if width == 0 || height == 0 {
        return Err(ErrorCode::BadRequest);
    }
    let refresh = match refresh_raw {
        Some(raw) => {
            let trimmed = raw
                .strip_suffix("Hz")
                .or_else(|| raw.strip_suffix("hz"))
                .unwrap_or(raw);
            let hz = trimmed.parse::<f64>().map_err(|_| ErrorCode::BadRequest)?;
            if !hz.is_finite() || hz <= 0.0 {
                return Err(ErrorCode::BadRequest);
            }
            Some(hz)
        }
        None => None,
    };
    Ok(serde_json::json!({
        "Specific": {
            "width": width,
            "height": height,
            "refresh": refresh,
        }
    }))
}

/// Read a single newline-delimited JSON frame without ever allocating past `max_bytes`.
///
/// Cancel-safe for use inside `tokio::select!`: callers own `buf` and clear it only after
/// a complete frame is returned, so an interleaved cancellation during `fill_buf()` never
/// discards bytes already read from the underlying stream.
#[cfg(unix)]
async fn read_bounded_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> std::io::Result<usize> {
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(buf.len());
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if buf.len().saturating_add(take) > max_bytes {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "niri IPC line exceeded max size",
                ));
            }
            buf.extend_from_slice(&available[..take]);
            reader.consume(take);
            return Ok(buf.len());
        }
        let len = available.len();
        if buf.len().saturating_add(len) > max_bytes {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "niri IPC line exceeded max size",
            ));
        }
        buf.extend_from_slice(available);
        reader.consume(len);
    }
}

#[cfg(unix)]
pub(super) async fn run_niri_event_stream(
    backend: &NiriCompositorBackend,
    socket_path: &Path,
    shutdown_rx: &mut watch::Receiver<bool>,
    poll_interval: Duration,
) -> bool {
    let Ok(Ok(mut stream)) =
        tokio::time::timeout(NIRI_IPC_TIMEOUT, UnixStream::connect(socket_path)).await
    else {
        return false;
    };
    if !matches!(
        tokio::time::timeout(NIRI_IPC_TIMEOUT, stream.write_all(b"\"EventStream\"\n")).await,
        Ok(Ok(()))
    ) {
        return false;
    }
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    let Ok(Ok(n)) = tokio::time::timeout(
        NIRI_IPC_TIMEOUT,
        read_bounded_line(&mut reader, &mut line, NIRI_MAX_RESPONSE_BYTES),
    )
    .await
    else {
        return false;
    };
    if n == 0 {
        return false;
    }
    let Ok(ack) = serde_json::from_slice::<Value>(&line) else {
        return false;
    };
    line.clear();
    if ack.get("Ok").is_none() {
        return false;
    }
    let _ = backend.refresh_from_niri().await;
    // Upstream `niri_ipc::Event` has no output-configuration event, so keep a periodic refresh
    // timer active alongside the healthy stream to detect display-only changes.
    let mut refresh_tick = tokio::time::interval(poll_interval);
    refresh_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    refresh_tick.tick().await;
    enum StreamStep {
        Shutdown,
        Event(std::io::Result<usize>),
        RefreshTick,
    }
    loop {
        let step = tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    StreamStep::Shutdown
                } else {
                    continue;
                }
            }
            res = read_bounded_line(&mut reader, &mut line, NIRI_MAX_RESPONSE_BYTES) => {
                StreamStep::Event(res)
            }
            _ = refresh_tick.tick() => StreamStep::RefreshTick,
        };
        match step {
            StreamStep::Shutdown => return true,
            StreamStep::Event(Ok(0) | Err(_)) => return false,
            StreamStep::Event(Ok(_)) => {
                line.clear();
                let _ = backend.refresh_from_niri().await;
            }
            StreamStep::RefreshTick => {
                let _ = backend.refresh_from_niri().await;
            }
        }
    }
}

#[cfg(not(unix))]
pub(super) async fn run_niri_event_stream(
    _backend: &NiriCompositorBackend,
    _socket_path: &Path,
    _shutdown_rx: &mut watch::Receiver<bool>,
    _poll_interval: Duration,
) -> bool {
    false
}

#[cfg(unix)]
pub(super) async fn niri_ipc_request(
    socket_path: &Path,
    request_json: &str,
) -> Result<Value, ErrorCode> {
    let fut = async {
        let mut stream = UnixStream::connect(socket_path)
            .await
            .map_err(|_| ErrorCode::Io)?;
        let mut line = String::with_capacity(request_json.len() + 1);
        line.push_str(request_json);
        line.push('\n');
        stream
            .write_all(line.as_bytes())
            .await
            .map_err(|_| ErrorCode::Io)?;
        stream.shutdown().await.map_err(|_| ErrorCode::Io)?;

        let mut reader = BufReader::new(stream.take((NIRI_MAX_RESPONSE_BYTES + 1) as u64));
        let mut response = Vec::new();
        reader
            .read_until(b'\n', &mut response)
            .await
            .map_err(|_| ErrorCode::Io)?;
        if response.len() > NIRI_MAX_RESPONSE_BYTES {
            return Err(ErrorCode::Io);
        }
        serde_json::from_slice::<Value>(&response).map_err(|_| ErrorCode::Io)
    };
    tokio::time::timeout(NIRI_IPC_TIMEOUT, fut)
        .await
        .map_err(|_| ErrorCode::Io)?
}

#[cfg(not(unix))]
pub(super) async fn niri_ipc_request(
    _socket_path: &Path,
    _request_json: &str,
) -> Result<Value, ErrorCode> {
    Err(ErrorCode::Unsupported)
}

/// Parse a `niri` IPC `"Workspaces"` reply (`{"Ok":{"Workspaces":[...]}}`) into a
/// `workspace_id -> output_name` lookup map.
pub fn parse_niri_workspaces_reply(reply: &Value) -> Result<BTreeMap<u64, String>, ErrorCode> {
    let arr = reply
        .get("Ok")
        .and_then(|ok| ok.get("Workspaces"))
        .and_then(Value::as_array)
        .ok_or(ErrorCode::Io)?;
    let mut out = BTreeMap::new();
    for item in arr {
        let Some(id) = item.get("id").and_then(Value::as_u64) else {
            continue;
        };
        if let Some(output) = item.get("output").and_then(Value::as_str) {
            out.insert(id, output.to_string());
        }
    }
    Ok(out)
}

/// Parse a `niri` IPC `"Windows"` reply (`{"Ok":{"Windows":[...]}}`) into canonical [`WindowMeta`],
/// resolving each window's monitor name through `workspace_id` using `workspace_outputs`.
pub fn parse_niri_windows_with_workspaces(
    reply: &Value,
    workspace_outputs: &BTreeMap<u64, String>,
) -> Result<Vec<WindowMeta>, ErrorCode> {
    let arr = reply
        .get("Ok")
        .and_then(|ok| ok.get("Windows"))
        .and_then(Value::as_array)
        .ok_or(ErrorCode::Io)?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(raw_id) = item.get("id").and_then(Value::as_u64) else {
            continue;
        };
        let app_id = item
            .get("app_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let title = item
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let pid = item
            .get("pid")
            .and_then(Value::as_i64)
            .and_then(|v| u32::try_from(v).ok());
        let focused = item
            .get("is_focused")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let column_index = item
            .get("layout")
            .and_then(|l| l.get("pos_in_scrolling_layout"))
            .and_then(Value::as_array)
            .and_then(|pos| pos.first())
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok());
        let window_size = item
            .get("layout")
            .and_then(|l| l.get("window_size"))
            .and_then(Value::as_array);
        let width = window_size
            .and_then(|s| s.first())
            .and_then(Value::as_i64)
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0);
        let height = window_size
            .and_then(|s| s.get(1))
            .and_then(Value::as_i64)
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0);
        let output = item
            .get("workspace_id")
            .and_then(Value::as_u64)
            .and_then(|ws_id| workspace_outputs.get(&ws_id))
            .cloned();
        out.push(WindowMeta {
            id: format!("w-{raw_id}"),
            app_id,
            title,
            pid,
            cgroup: None,
            alan_process: None,
            output,
            column_index,
            rect: WindowRect {
                x: 0,
                y: 0,
                width,
                height,
            },
            focused,
            privacy_shield: PrivacyShieldMode::Normal,
        });
    }
    Ok(out)
}

/// Parse a `niri` IPC `"Windows"` reply without a workspace table (`output` left as `None`).
pub fn parse_niri_windows_reply(reply: &Value) -> Result<Vec<WindowMeta>, ErrorCode> {
    parse_niri_windows_with_workspaces(reply, &BTreeMap::new())
}

/// Parse a `niri` IPC `"Outputs"` reply (`{"Ok":{"Outputs":{...}}}`) into [`DisplayOutputMeta`].
pub fn parse_niri_outputs_reply(reply: &Value) -> Result<Vec<DisplayOutputMeta>, ErrorCode> {
    let map = reply
        .get("Ok")
        .and_then(|ok| ok.get("Outputs"))
        .and_then(Value::as_object)
        .ok_or(ErrorCode::Io)?;
    let mut out = Vec::with_capacity(map.len());
    for (name, val) in map {
        // Upstream `niri_ipc::Output.logical` serializes as `null` when an output is disabled;
        // check `as_object()` rather than `is_some()` and never infer DPMS power state from it.
        let logical = val.get("logical").and_then(Value::as_object);
        let modes = val.get("modes").and_then(Value::as_array);
        let current_idx = val
            .get("current_mode")
            .and_then(Value::as_u64)
            .and_then(|v| usize::try_from(v).ok());
        let current_mode = current_idx.and_then(|idx| modes.and_then(|m| m.get(idx)));
        let width = current_mode
            .and_then(|m| m.get("width"))
            .and_then(Value::as_u64)
            .or_else(|| logical.and_then(|l| l.get("width")).and_then(Value::as_u64))
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0);
        let height = current_mode
            .and_then(|m| m.get("height"))
            .and_then(Value::as_u64)
            .or_else(|| {
                logical
                    .and_then(|l| l.get("height"))
                    .and_then(Value::as_u64)
            })
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0);
        let refresh_mhz = current_mode
            .and_then(|m| m.get("refresh_rate"))
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(60_000);
        let logical_x = logical
            .and_then(|l| l.get("x"))
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
            .unwrap_or(0);
        let logical_y = logical
            .and_then(|l| l.get("y"))
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
            .unwrap_or(0);
        let scale = logical
            .and_then(|l| l.get("scale"))
            .and_then(Value::as_f64)
            .map_or(1.0, |v| v as f32);
        out.push(DisplayOutputMeta {
            name: name.clone(),
            width,
            height,
            refresh_mhz,
            logical_x,
            logical_y,
            scale,
            enabled: logical.is_some(),
            dpms_on: None,
            brightness_percent: None,
        });
    }
    Ok(out)
}

//! Linux live D-Bus (`zbus 6`) and PipeWire (`wpctl`) adapters for `alan-sys-host`.
//!
//! Strictly compiled under `#[cfg(target_os = "linux")]` with zero `unsafe` code, zero shell
//! interpolation, bounded wall-clock timeouts, and fail-closed credential isolation (NetworkManager
//! `GetSecrets` is never invoked).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::poll_fn;
use std::os::fd::OwnedFd as StdOwnedFd;
use std::pin::Pin;
use std::process::Stdio;
use std::time::Duration;

use alan_ap::ErrorCode;
use tokio::process::Command;
use tokio::sync::watch;
use zbus::export::futures_core::Stream as FuturesStream;
use zbus::proxy::{Builder as ProxyBuilder, CacheProperties};
use zbus::{Connection, ObjectPath, OwnedFd, OwnedObjectPath, OwnedVariant, Proxy};

use super::host::{AudioControlCommand, NetConnectivity, NetControlCommand, PowerProfile};
use super::host_parsers::{
    ParsedUpowerSnapshot, ParsedWpctlAudio, extract_nm_profile_identity_from_strings,
    map_nm_connectivity, parse_nm_ssid_bytes, parse_upower_snapshot, parse_wpctl_get_volume,
    parse_wpctl_status,
};

const DBUS_TIMEOUT: Duration = Duration::from_secs(2);
const WPCTL_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_WPCTL_OUTPUT_BYTES: usize = 256 * 1024;

const LOGIND_DEST: &str = "org.freedesktop.login1";
const LOGIND_MANAGER_PATH: &str = "/org/freedesktop/login1";
const LOGIND_MANAGER_IFACE: &str = "org.freedesktop.login1.Manager";
const LOGIND_SESSION_IFACE: &str = "org.freedesktop.login1.Session";

const UPOWER_DEST: &str = "org.freedesktop.UPower";
const UPOWER_PATH: &str = "/org/freedesktop/UPower";
const UPOWER_IFACE: &str = "org.freedesktop.UPower";
const UPOWER_DISPLAY_DEVICE_PATH: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
const UPOWER_DEVICE_IFACE: &str = "org.freedesktop.UPower.Device";

const POWER_PROFILES_PRIMARY: (&str, &str, &str) = (
    "org.freedesktop.UPower.PowerProfiles",
    "/org/freedesktop/UPower/PowerProfiles",
    "org.freedesktop.UPower.PowerProfiles",
);
const POWER_PROFILES_FALLBACK: (&str, &str, &str) = (
    "net.hadess.PowerProfiles",
    "/net/hadess/PowerProfiles",
    "net.hadess.PowerProfiles",
);

const NM_DEST: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const NM_IFACE: &str = "org.freedesktop.NetworkManager";
const NM_ACTIVE_CONN_IFACE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const NM_DEVICE_IFACE: &str = "org.freedesktop.NetworkManager.Device";
const NM_WIRELESS_IFACE: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const NM_AP_IFACE: &str = "org.freedesktop.NetworkManager.AccessPoint";
const NM_SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
const NM_SETTINGS_IFACE: &str = "org.freedesktop.NetworkManager.Settings";
const NM_SETTINGS_CONN_IFACE: &str = "org.freedesktop.NetworkManager.Settings.Connection";

pub(super) struct LiveNetSnapshot {
    pub connectivity: NetConnectivity,
    pub active_interfaces: Vec<String>,
    pub wifi_enabled: bool,
    pub active_ssid: Option<String>,
    pub vpn_active: bool,
    pub last_wifi_scan: Option<i64>,
}

pub(super) struct LivePowerSnapshot {
    pub upower: ParsedUpowerSnapshot,
    pub power_profile: Option<PowerProfile>,
}

async fn uncached_proxy<'a, P>(
    conn: &Connection,
    dest: &'a str,
    path: P,
    iface: &'a str,
) -> Result<Proxy<'a>, ErrorCode>
where
    P: TryInto<ObjectPath<'a>>,
    P::Error: Into<zbus::Error>,
{
    ProxyBuilder::<Proxy<'a>>::new(conn)
        .destination(dest)
        .path(path)
        .interface(iface)
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .map_err(|_| ErrorCode::Io)
}

fn map_dbus_error(err: &zbus::Error) -> ErrorCode {
    match err {
        zbus::Error::FDO(fdo) => match &**fdo {
            zbus::fdo::Error::ServiceUnknown(_)
            | zbus::fdo::Error::NameHasNoOwner(_)
            | zbus::fdo::Error::UnknownObject(_)
            | zbus::fdo::Error::UnknownInterface(_)
            | zbus::fdo::Error::UnknownMethod(_)
            | zbus::fdo::Error::NotSupported(_) => ErrorCode::Unsupported,
            zbus::fdo::Error::AccessDenied(_) | zbus::fdo::Error::AuthFailed(_) => {
                ErrorCode::NoAccess
            }
            zbus::fdo::Error::InvalidArgs(_) => ErrorCode::BadRequest,
            _ => ErrorCode::Io,
        },
        zbus::Error::MethodError(name, ..) => {
            let text = name.as_str();
            if text.contains("UnknownDevice") || text.contains("UnknownConnection") {
                ErrorCode::NotFound
            } else if text.contains("PermissionDenied") || text.contains("NotAuthorized") {
                ErrorCode::NoAccess
            } else if text.contains("Invalid") {
                ErrorCode::BadRequest
            } else {
                ErrorCode::Io
            }
        }
        _ => ErrorCode::Io,
    }
}

pub(super) async fn connect_system_bus() -> Result<Connection, ErrorCode> {
    tokio::time::timeout(DBUS_TIMEOUT, Connection::system())
        .await
        .map_err(|_| ErrorCode::Io)?
        .map_err(|_| ErrorCode::Io)
}

// ---------------------------------------------------------------------------
// PipeWire (`wpctl`) non-interactive argv execution
// ---------------------------------------------------------------------------

async fn run_wpctl(wpctl_bin: &str, args: &[&str]) -> Result<String, ErrorCode> {
    let fut = async {
        let output = Command::new(wpctl_bin)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|err| match err.kind() {
                std::io::ErrorKind::NotFound => ErrorCode::Unsupported,
                _ => ErrorCode::Io,
            })?;
        if !output.status.success() {
            return Err(ErrorCode::Io);
        }
        if output.stdout.len() > MAX_WPCTL_OUTPUT_BYTES {
            return Err(ErrorCode::Io);
        }
        String::from_utf8(output.stdout).map_err(|_| ErrorCode::Io)
    };
    tokio::time::timeout(WPCTL_TIMEOUT, fut)
        .await
        .map_err(|_| ErrorCode::Io)?
}

pub(super) async fn fetch_audio_snapshot(wpctl_bin: &str) -> Result<ParsedWpctlAudio, ErrorCode> {
    let status_out = run_wpctl(wpctl_bin, &["status"]).await?;
    let mut parsed = parse_wpctl_status(&status_out);
    if (parsed.volume_percent.is_none() || parsed.muted.is_none())
        && let Ok(vol_out) = run_wpctl(wpctl_bin, &["get-volume", "@DEFAULT_AUDIO_SINK@"]).await
        && let Some((vol, muted)) = parse_wpctl_get_volume(&vol_out)
    {
        parsed.volume_percent = Some(vol);
        parsed.muted = Some(muted);
    }
    Ok(parsed)
}

pub(super) async fn exec_audio_ctl(
    wpctl_bin: &str,
    command: &AudioControlCommand,
    known_sinks: &BTreeMap<String, super::host::AudioEndpointMeta>,
    known_sources: &BTreeMap<String, super::host::AudioEndpointMeta>,
) -> Result<(), ErrorCode> {
    match command {
        AudioControlCommand::SetVolume { percent } => {
            let pct_arg = format!("{percent}%");
            run_wpctl(
                wpctl_bin,
                &[
                    "set-volume",
                    "--limit",
                    "1.0",
                    "@DEFAULT_AUDIO_SINK@",
                    &pct_arg,
                ],
            )
            .await?;
        }
        AudioControlCommand::Mute => {
            run_wpctl(wpctl_bin, &["set-mute", "@DEFAULT_AUDIO_SINK@", "1"]).await?;
        }
        AudioControlCommand::Unmute => {
            run_wpctl(wpctl_bin, &["set-mute", "@DEFAULT_AUDIO_SINK@", "0"]).await?;
        }
        AudioControlCommand::ToggleMute => {
            run_wpctl(wpctl_bin, &["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"]).await?;
        }
        AudioControlCommand::SetDefaultSink { id } => {
            if !known_sinks.contains_key(id) {
                return Err(ErrorCode::NotFound);
            }
            if id.parse::<u32>().is_err() {
                return Err(ErrorCode::BadRequest);
            }
            run_wpctl(wpctl_bin, &["set-default", id]).await?;
        }
        AudioControlCommand::SetDefaultSource { id } => {
            if !known_sources.contains_key(id) {
                return Err(ErrorCode::NotFound);
            }
            if id.parse::<u32>().is_err() {
                return Err(ErrorCode::BadRequest);
            }
            run_wpctl(wpctl_bin, &["set-default", id]).await?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// NetworkManager (`org.freedesktop.NetworkManager`) — zero secret reads
// ---------------------------------------------------------------------------

pub(super) async fn fetch_net_snapshot(conn: &Connection) -> Result<LiveNetSnapshot, ErrorCode> {
    tokio::time::timeout(DBUS_TIMEOUT, fetch_net_snapshot_inner(conn))
        .await
        .map_err(|_| ErrorCode::Io)?
}

async fn fetch_net_snapshot_inner(conn: &Connection) -> Result<LiveNetSnapshot, ErrorCode> {
    let nm = uncached_proxy(conn, NM_DEST, NM_PATH, NM_IFACE).await?;
    let connectivity_code: u32 = nm
        .get_property("Connectivity")
        .await
        .map_err(|e| map_dbus_error(&e))?;
    let wifi_enabled: bool = nm
        .get_property("WirelessEnabled")
        .await
        .map_err(|e| map_dbus_error(&e))?;
    let active_paths: Vec<OwnedObjectPath> = nm
        .get_property("ActiveConnections")
        .await
        .map_err(|e| map_dbus_error(&e))?;

    let mut active_ifaces = BTreeSet::new();
    let mut vpn_active = false;
    let mut active_ssid: Option<String> = None;
    let mut last_wifi_scan: Option<i64> = None;

    for active_path in active_paths {
        let Ok(active_proxy) =
            uncached_proxy(conn, NM_DEST, active_path.as_ref(), NM_ACTIVE_CONN_IFACE).await
        else {
            continue;
        };
        let is_vpn: bool = active_proxy.get_property("Vpn").await.unwrap_or(false);
        let conn_type: String = active_proxy.get_property("Type").await.unwrap_or_default();
        if is_vpn || matches!(conn_type.as_str(), "vpn" | "wireguard") {
            vpn_active = true;
        }
        let devices: Vec<OwnedObjectPath> = active_proxy
            .get_property("Devices")
            .await
            .unwrap_or_default();
        for dev_path in devices {
            if let Ok(dev_proxy) =
                uncached_proxy(conn, NM_DEST, dev_path.as_ref(), NM_DEVICE_IFACE).await
                && let Ok(iface) = dev_proxy.get_property::<String>("Interface").await
                && !iface.is_empty()
            {
                active_ifaces.insert(iface);
            }
            if conn_type == "802-11-wireless"
                && let Ok(wifi_proxy) =
                    uncached_proxy(conn, NM_DEST, dev_path.as_ref(), NM_WIRELESS_IFACE).await
            {
                if let Ok(scan_ts) = wifi_proxy.get_property::<i64>("LastScan").await
                    && scan_ts > 0
                {
                    last_wifi_scan = Some(last_wifi_scan.map_or(scan_ts, |prev| prev.max(scan_ts)));
                }
                if active_ssid.is_none()
                    && let Ok(ap_path) = wifi_proxy
                        .get_property::<OwnedObjectPath>("ActiveAccessPoint")
                        .await
                    && ap_path.as_str() != "/"
                    && let Ok(ap_proxy) =
                        uncached_proxy(conn, NM_DEST, ap_path.as_ref(), NM_AP_IFACE).await
                    && let Ok(ssid_bytes) = ap_proxy.get_property::<Vec<u8>>("Ssid").await
                {
                    active_ssid = parse_nm_ssid_bytes(&ssid_bytes);
                }
            }
        }
    }

    Ok(LiveNetSnapshot {
        connectivity: map_nm_connectivity(connectivity_code),
        active_interfaces: active_ifaces.into_iter().collect(),
        wifi_enabled,
        active_ssid,
        vpn_active,
        last_wifi_scan,
    })
}

pub(super) async fn exec_net_ctl(
    conn: &Connection,
    command: &NetControlCommand,
) -> Result<(), ErrorCode> {
    tokio::time::timeout(DBUS_TIMEOUT, exec_net_ctl_inner(conn, command))
        .await
        .map_err(|_| ErrorCode::Io)?
}

async fn exec_net_ctl_inner(
    conn: &Connection,
    command: &NetControlCommand,
) -> Result<(), ErrorCode> {
    let nm = uncached_proxy(conn, NM_DEST, NM_PATH, NM_IFACE).await?;
    match command {
        NetControlCommand::Wifi { enabled } => nm
            .set_property("WirelessEnabled", *enabled)
            .await
            .map_err(|e| map_dbus_error(&zbus::Error::from(e))),
        NetControlCommand::Connect { saved_profile } => {
            let settings =
                uncached_proxy(conn, NM_DEST, NM_SETTINGS_PATH, NM_SETTINGS_IFACE).await?;
            let conn_paths: Vec<OwnedObjectPath> = settings
                .call("ListConnections", &())
                .await
                .map_err(|e| map_dbus_error(&e))?;

            let mut matched: Option<OwnedObjectPath> = None;
            for path in conn_paths {
                let Ok(conn_proxy) =
                    uncached_proxy(conn, NM_DEST, path.as_ref(), NM_SETTINGS_CONN_IFACE).await
                else {
                    continue;
                };
                // SECURITY: Only invoke `GetSettings` (never `GetSecrets`) and project ONLY
                // `connection.id` / `connection.uuid`; ignore every other section.
                let Ok(raw_settings) = conn_proxy
                    .call::<_, _, HashMap<String, HashMap<String, OwnedVariant>>>(
                        "GetSettings",
                        &(),
                    )
                    .await
                else {
                    continue;
                };
                let Some(conn_section) = raw_settings.get("connection") else {
                    continue;
                };
                let pairs: Vec<(&str, &str)> = conn_section
                    .iter()
                    .filter_map(|(k, v)| <&str>::try_from(v).ok().map(|s| (k.as_str(), s)))
                    .collect();
                let identity = extract_nm_profile_identity_from_strings([("connection", pairs)]);
                if identity.matches(saved_profile) {
                    matched = Some(path);
                    break;
                }
            }

            let target = matched.ok_or(ErrorCode::NotFound)?;
            let root = ObjectPath::try_from("/").map_err(|_| ErrorCode::Io)?;
            let _: OwnedObjectPath = nm
                .call("ActivateConnection", &(target, &root, &root))
                .await
                .map_err(|e| map_dbus_error(&e))?;
            Ok(())
        }
        NetControlCommand::Disconnect { iface } => {
            let dev_path: OwnedObjectPath = nm
                .call("GetDeviceByIpIface", &(iface.as_str(),))
                .await
                .map_err(|e| map_dbus_error(&e))?;
            let dev = uncached_proxy(conn, NM_DEST, dev_path.as_ref(), NM_DEVICE_IFACE).await?;
            dev.call::<_, _, ()>("Disconnect", &())
                .await
                .map_err(|e| map_dbus_error(&e))
        }
    }
}

// ---------------------------------------------------------------------------
// UPower, PowerProfiles, and `systemd-logind`
// ---------------------------------------------------------------------------

pub(super) async fn fetch_power_snapshot(
    conn: &Connection,
) -> Result<LivePowerSnapshot, ErrorCode> {
    tokio::time::timeout(DBUS_TIMEOUT, fetch_power_snapshot_inner(conn))
        .await
        .map_err(|_| ErrorCode::Io)?
}

async fn fetch_power_snapshot_inner(conn: &Connection) -> Result<LivePowerSnapshot, ErrorCode> {
    let upower = uncached_proxy(conn, UPOWER_DEST, UPOWER_PATH, UPOWER_IFACE).await?;
    let on_battery: bool = upower
        .get_property("OnBattery")
        .await
        .map_err(|e| map_dbus_error(&e))?;
    let display_path: OwnedObjectPath = match upower.call("GetDisplayDevice", &()).await {
        Ok(path) => path,
        Err(_) => {
            OwnedObjectPath::try_from(UPOWER_DISPLAY_DEVICE_PATH).map_err(|_| ErrorCode::Io)?
        }
    };
    let device = uncached_proxy(
        conn,
        UPOWER_DEST,
        display_path.as_ref(),
        UPOWER_DEVICE_IFACE,
    )
    .await?;
    let dev_type: u32 = device.get_property("Type").await.unwrap_or(0);
    let is_present: bool = device.get_property("IsPresent").await.unwrap_or(false);
    let percentage: f64 = device.get_property("Percentage").await.unwrap_or(0.0);
    let state_code: u32 = device.get_property("State").await.unwrap_or(0);
    let time_to_empty: i64 = device.get_property("TimeToEmpty").await.unwrap_or(0);
    let warning_level: u32 = device.get_property("WarningLevel").await.unwrap_or(0);

    let upower_snap = parse_upower_snapshot(
        on_battery,
        dev_type,
        is_present,
        percentage,
        state_code,
        time_to_empty,
        warning_level,
    );
    let power_profile = read_power_profile(conn).await;
    Ok(LivePowerSnapshot {
        upower: upower_snap,
        power_profile,
    })
}

async fn read_power_profile(conn: &Connection) -> Option<PowerProfile> {
    for (dest, path, iface) in [POWER_PROFILES_PRIMARY, POWER_PROFILES_FALLBACK] {
        let Ok(proxy) = uncached_proxy(conn, dest, path, iface).await else {
            continue;
        };
        if let Ok(raw) = proxy.get_property::<String>("ActiveProfile").await
            && let Some(profile) = PowerProfile::parse(&raw)
        {
            return Some(profile);
        }
    }
    None
}

pub(super) async fn exec_power_profile(
    conn: &Connection,
    profile: PowerProfile,
) -> Result<(), ErrorCode> {
    tokio::time::timeout(DBUS_TIMEOUT, async {
        let mut last_err = ErrorCode::Unsupported;
        for (dest, path, iface) in [POWER_PROFILES_PRIMARY, POWER_PROFILES_FALLBACK] {
            let Ok(proxy) = uncached_proxy(conn, dest, path, iface).await else {
                continue;
            };
            match proxy.set_property("ActiveProfile", profile.as_str()).await {
                Ok(()) => return Ok(()),
                Err(err) => {
                    let mapped = map_dbus_error(&zbus::Error::from(err));
                    if mapped != ErrorCode::Unsupported {
                        return Err(mapped);
                    }
                    last_err = mapped;
                }
            }
        }
        Err(last_err)
    })
    .await
    .map_err(|_| ErrorCode::Io)?
}

pub(super) async fn exec_logind_inhibit(
    conn: &Connection,
    reason: &str,
) -> Result<StdOwnedFd, ErrorCode> {
    tokio::time::timeout(DBUS_TIMEOUT, async {
        let manager =
            uncached_proxy(conn, LOGIND_DEST, LOGIND_MANAGER_PATH, LOGIND_MANAGER_IFACE).await?;
        let fd: OwnedFd = manager
            .call("Inhibit", &("sleep:idle", "alan-sys-host", reason, "block"))
            .await
            .map_err(|e| map_dbus_error(&e))?;
        Ok(StdOwnedFd::from(fd))
    })
    .await
    .map_err(|_| ErrorCode::Io)?
}

async fn resolve_logind_session_path(manager: &Proxy<'_>) -> Option<OwnedObjectPath> {
    if let Ok(path) = manager
        .call::<_, _, OwnedObjectPath>("GetSessionByPID", &(std::process::id(),))
        .await
    {
        return Some(path);
    }
    if let Ok(session_id) = std::env::var("XDG_SESSION_ID")
        && !session_id.trim().is_empty()
        && let Ok(path) = manager
            .call::<_, _, OwnedObjectPath>("GetSession", &(session_id.trim(),))
            .await
    {
        return Some(path);
    }
    None
}

pub(super) async fn exec_logind_lock(conn: &Connection) -> Result<(), ErrorCode> {
    tokio::time::timeout(DBUS_TIMEOUT, async {
        let manager =
            uncached_proxy(conn, LOGIND_DEST, LOGIND_MANAGER_PATH, LOGIND_MANAGER_IFACE).await?;
        if let Some(session_path) = resolve_logind_session_path(&manager).await {
            let session = uncached_proxy(
                conn,
                LOGIND_DEST,
                session_path.as_ref(),
                LOGIND_SESSION_IFACE,
            )
            .await?;
            return session
                .call::<_, _, ()>("Lock", &())
                .await
                .map_err(|e| map_dbus_error(&e));
        }
        manager
            .call::<_, _, ()>("LockSessions", &())
            .await
            .map_err(|e| map_dbus_error(&e))
    })
    .await
    .map_err(|_| ErrorCode::Io)?
}

pub(super) async fn exec_logind_suspend(conn: &Connection) -> Result<(), ErrorCode> {
    tokio::time::timeout(DBUS_TIMEOUT, async {
        let manager =
            uncached_proxy(conn, LOGIND_DEST, LOGIND_MANAGER_PATH, LOGIND_MANAGER_IFACE).await?;
        manager
            .call::<_, _, ()>("Suspend", &(false,))
            .await
            .map_err(|e| map_dbus_error(&e))
    })
    .await
    .map_err(|_| ErrorCode::Io)?
}

async fn next_stream_item<S: FuturesStream>(mut stream: Pin<&mut S>) -> Option<S::Item> {
    poll_fn(|cx| stream.as_mut().poll_next(cx)).await
}

/// Subscribe to `org.freedesktop.login1.Manager.PrepareForSleep` while running bounded periodic
/// host refreshes until shutdown or bus disconnect.
pub(super) async fn run_linux_observer_session<F, G>(
    shutdown_rx: &mut watch::Receiver<bool>,
    poll_interval: Duration,
    on_prepare_for_sleep: F,
    on_refresh_tick: G,
) -> bool
where
    F: Fn(bool) + Send,
    G: Fn() -> Pin<Box<dyn std::future::Future<Output = ()> + Send>> + Send,
{
    let setup = tokio::select! {
        biased;
        changed = shutdown_rx.changed() => {
            return changed.is_err() || *shutdown_rx.borrow();
        }
        res = tokio::time::timeout(DBUS_TIMEOUT, async {
            let conn = Connection::system().await.ok()?;
            let manager = ProxyBuilder::<Proxy<'static>>::new(&conn)
                .destination(LOGIND_DEST)
                .path(LOGIND_MANAGER_PATH)
                .interface(LOGIND_MANAGER_IFACE)
                .cache_properties(CacheProperties::No)
                .build()
                .await
                .ok()?;
            let sleep_stream = manager.receive_signal("PrepareForSleep").await.ok()?;
            Some((manager, sleep_stream))
        }) => res,
    };
    let Ok(Some((_manager, sleep_stream))) = setup else {
        return false;
    };
    tokio::pin!(sleep_stream);

    let mut tick = tokio::time::interval(poll_interval);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tick.tick().await;

    enum Step {
        Shutdown,
        SleepSignal(Option<zbus::Message>),
        Tick,
    }

    loop {
        let step = tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    Step::Shutdown
                } else {
                    continue;
                }
            }
            msg = next_stream_item(sleep_stream.as_mut()) => Step::SleepSignal(msg),
            _ = tick.tick() => Step::Tick,
        };
        match step {
            Step::Shutdown => return true,
            Step::SleepSignal(None) => return false,
            Step::SleepSignal(Some(msg)) => {
                if let Ok(active) = msg.body().deserialize::<bool>() {
                    on_prepare_for_sleep(active);
                }
            }
            Step::Tick => {
                on_refresh_tick().await;
            }
        }
    }
}

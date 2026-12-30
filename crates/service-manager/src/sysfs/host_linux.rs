//! System-host backend (`LinuxHostBackend`) and multi-socket `aP` exporter
//! (`AlanSysHostService`) backing `/srv/sys-{audio,net,power}`.
//!
//! On Linux, drives PipeWire audio via bounded non-interactive `wpctl` argv execution and
//! drives NetworkManager, UPower, PowerProfiles, and `systemd-logind` over pure-Rust `zbus 6`
//! system D-Bus proxies (including kernel `OwnedFd`-backed sleep inhibitors and
//! `PrepareForSleep` event observation).
//!
//! On non-Linux hosts, live hardware controls fail closed with [`ErrorCode::Unsupported`] while
//! preserving all cross-platform parsers and Unix-socket `aP` service testing.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use alan_ap::ErrorCode;
#[cfg(unix)]
use alan_ap::{FileServer, export_file_server};
#[cfg(unix)]
use anyhow::{Context, Result};
use async_trait::async_trait;
use chrono::Utc;
#[cfg(any(target_os = "linux", test))]
use serde_json::json;
#[cfg(unix)]
use tokio::io::BufReader;
#[cfg(unix)]
use tokio::net::UnixListener;
use tokio::sync::{Mutex, watch};
use tokio::task::JoinHandle;
#[cfg(unix)]
use tokio::task::JoinSet;

#[cfg(unix)]
use super::SysMountPolicy;
use super::host::{
    AudioControlCommand, AudioEndpointMeta, AudioStatus, MAX_POWER_INHIBITORS, NetConnectivity,
    NetControlCommand, NetStatus, PowerBatteryState, PowerControlCommand, PowerInhibitor,
    PowerProfile, PowerStatus, SysAudioDomain, SysHostBackend, SysNetDomain, SysPowerDomain,
};
#[cfg(any(target_os = "linux", test))]
use super::host_parsers::{HostNetSnapshot, HostPowerSnapshot};
pub use super::host_parsers::{
    LOW_BATTERY_THRESHOLD_PERCENT, NmSavedProfileIdentity, ParsedUpowerSnapshot, ParsedWpctlAudio,
    extract_nm_profile_identity_from_strings, map_nm_connectivity, map_upower_device_state,
    parse_nm_ssid_bytes, parse_upower_snapshot, parse_wpctl_get_volume, parse_wpctl_status,
};
#[cfg(unix)]
use super::server::SysDomainFs;
use super::{SysDomain, SysEventLog};

#[cfg(target_os = "linux")]
use super::host_dbus;

/// Configuration for [`LinuxHostBackend`].
#[derive(Debug, Clone)]
pub struct LinuxHostConfig {
    /// Executable path or name for PipeWire's `wpctl` CLI (invoked directly via argv, never a shell).
    pub wpctl_bin: String,
}

impl Default for LinuxHostConfig {
    fn default() -> Self {
        Self {
            wpctl_bin: "wpctl".to_string(),
        }
    }
}

struct HeldInhibitor {
    meta: PowerInhibitor,
    #[cfg(target_os = "linux")]
    _fd: std::os::fd::OwnedFd,
}

struct LinuxHostState {
    audio_connected: bool,
    #[cfg(any(target_os = "linux", test))]
    audio_had_snapshot: bool,
    audio_gen: u64,
    sinks: BTreeMap<String, AudioEndpointMeta>,
    sources: BTreeMap<String, AudioEndpointMeta>,
    default_sink: Option<String>,
    default_source: Option<String>,
    volume_percent: Option<u8>,
    muted: Option<bool>,

    net_connected: bool,
    #[cfg(any(target_os = "linux", test))]
    net_had_snapshot: bool,
    net_gen: u64,
    connectivity: NetConnectivity,
    active_interfaces: Vec<String>,
    wifi_enabled: bool,
    active_ssid: Option<String>,
    vpn_active: bool,
    #[cfg(any(target_os = "linux", test))]
    last_wifi_scan: Option<i64>,

    power_connected: bool,
    #[cfg(any(target_os = "linux", test))]
    power_had_snapshot: bool,
    power_gen: u64,
    on_ac: bool,
    battery_percent: Option<u8>,
    battery_state: PowerBatteryState,
    time_to_empty_secs: Option<u64>,
    power_profile: Option<PowerProfile>,
    #[cfg(any(target_os = "linux", test))]
    low_battery_notified: bool,
    #[cfg(target_os = "linux")]
    next_inhibitor_seq: u64,
    inhibitors: BTreeMap<String, HeldInhibitor>,
}

impl Default for LinuxHostState {
    fn default() -> Self {
        Self {
            audio_connected: false,
            #[cfg(any(target_os = "linux", test))]
            audio_had_snapshot: false,
            audio_gen: 1,
            sinks: BTreeMap::new(),
            sources: BTreeMap::new(),
            default_sink: None,
            default_source: None,
            volume_percent: None,
            muted: None,

            net_connected: false,
            #[cfg(any(target_os = "linux", test))]
            net_had_snapshot: false,
            net_gen: 1,
            connectivity: NetConnectivity::Unknown,
            active_interfaces: Vec::new(),
            wifi_enabled: false,
            active_ssid: None,
            vpn_active: false,
            #[cfg(any(target_os = "linux", test))]
            last_wifi_scan: None,

            power_connected: false,
            #[cfg(any(target_os = "linux", test))]
            power_had_snapshot: false,
            power_gen: 1,
            on_ac: false,
            battery_percent: None,
            battery_state: PowerBatteryState::Unknown,
            time_to_empty_secs: None,
            power_profile: None,
            #[cfg(any(target_os = "linux", test))]
            low_battery_notified: false,
            #[cfg(target_os = "linux")]
            next_inhibitor_seq: 0,
            inhibitors: BTreeMap::new(),
        }
    }
}

impl LinuxHostState {
    fn mark_audio_disconnected(&mut self) {
        if self.audio_connected {
            self.audio_gen = self.audio_gen.saturating_add(1);
        }
        self.audio_connected = false;
        self.sinks.clear();
        self.sources.clear();
        self.default_sink = None;
        self.default_source = None;
        self.volume_percent = None;
        self.muted = None;
    }

    fn mark_net_disconnected(&mut self) {
        if self.net_connected {
            self.net_gen = self.net_gen.saturating_add(1);
        }
        self.net_connected = false;
        self.connectivity = NetConnectivity::Unknown;
        self.active_interfaces.clear();
        self.wifi_enabled = false;
        self.active_ssid = None;
        self.vpn_active = false;
    }

    fn mark_power_disconnected(&mut self) {
        if self.power_connected {
            self.power_gen = self.power_gen.saturating_add(1);
        }
        self.power_connected = false;
        self.on_ac = false;
        self.battery_percent = None;
        self.battery_state = PowerBatteryState::Unknown;
        self.time_to_empty_secs = None;
        self.power_profile = None;
        #[cfg(any(target_os = "linux", test))]
        {
            self.low_battery_notified = false;
        }
        // Preserve `self.inhibitors` so held `logind` `OwnedFd` leases are not dropped
        // on a transient UPower disconnect.
    }
}

/// Live Linux host hardware backend implementing [`SysHostBackend`].
///
/// Serializes snapshot refreshes through an internal `refresh_lock` so concurrent reads and
/// background observer ticks can never overwrite newer snapshots with stale replies.
pub struct LinuxHostBackend {
    #[cfg_attr(
        not(target_os = "linux"),
        allow(dead_code, reason = "wpctl binary is invoked only on Linux")
    )]
    wpctl_bin: String,
    refresh_lock: Mutex<()>,
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "power_ctl_lock serializes live Linux inhibitor mutations"
        )
    )]
    power_ctl_lock: Mutex<()>,
    state: Mutex<LinuxHostState>,
    audio_events: SysEventLog,
    net_events: SysEventLog,
    power_events: SysEventLog,
}

impl LinuxHostBackend {
    /// Create a new [`LinuxHostBackend`] with `config`.
    pub fn new(config: LinuxHostConfig) -> Self {
        Self {
            wpctl_bin: config.wpctl_bin,
            refresh_lock: Mutex::new(()),
            power_ctl_lock: Mutex::new(()),
            state: Mutex::new(LinuxHostState::default()),
            audio_events: SysEventLog::new(SysDomain::Audio),
            net_events: SysEventLog::new(SysDomain::Net),
            power_events: SysEventLog::new(SysDomain::Power),
        }
    }

    /// Perform one serialized refresh across audio, network, and power domains.
    pub async fn refresh_all(&self) -> Result<(), ErrorCode> {
        let _audio = self.refresh_audio().await;
        let _net = self.refresh_net().await;
        let _power = self.refresh_power().await;
        #[cfg(target_os = "linux")]
        {
            Ok(())
        }
        #[cfg(not(target_os = "linux"))]
        {
            Err(ErrorCode::Unsupported)
        }
    }

    /// Refresh PipeWire audio sinks, sources, volume, and mute posture.
    pub async fn refresh_audio(&self) -> Result<(), ErrorCode> {
        let _guard = self.refresh_lock.lock().await;
        #[cfg(target_os = "linux")]
        {
            match host_dbus::fetch_audio_snapshot(&self.wpctl_bin).await {
                Ok(parsed) => {
                    self.apply_audio_snapshot(parsed).await;
                    Ok(())
                }
                Err(code) => {
                    self.state.lock().await.mark_audio_disconnected();
                    Err(code)
                }
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.state.lock().await.mark_audio_disconnected();
            Err(ErrorCode::Unsupported)
        }
    }

    /// Refresh NetworkManager connectivity, active interfaces, Wi-Fi, and VPN status.
    pub async fn refresh_net(&self) -> Result<(), ErrorCode> {
        let _guard = self.refresh_lock.lock().await;
        #[cfg(target_os = "linux")]
        {
            let conn = match host_dbus::connect_system_bus().await {
                Ok(c) => c,
                Err(code) => {
                    self.state.lock().await.mark_net_disconnected();
                    return Err(code);
                }
            };
            match host_dbus::fetch_net_snapshot(&conn).await {
                Ok(snap) => {
                    self.apply_net_snapshot(snap).await;
                    Ok(())
                }
                Err(code) => {
                    self.state.lock().await.mark_net_disconnected();
                    Err(code)
                }
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.state.lock().await.mark_net_disconnected();
            Err(ErrorCode::Unsupported)
        }
    }

    /// Refresh UPower battery/AC state and active power profile.
    pub async fn refresh_power(&self) -> Result<(), ErrorCode> {
        let _guard = self.refresh_lock.lock().await;
        #[cfg(target_os = "linux")]
        {
            let conn = match host_dbus::connect_system_bus().await {
                Ok(c) => c,
                Err(code) => {
                    self.state.lock().await.mark_power_disconnected();
                    return Err(code);
                }
            };
            match host_dbus::fetch_power_snapshot(&conn).await {
                Ok(snap) => {
                    self.apply_power_snapshot(snap).await;
                    Ok(())
                }
                Err(code) => {
                    self.state.lock().await.mark_power_disconnected();
                    Err(code)
                }
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.state.lock().await.mark_power_disconnected();
            Err(ErrorCode::Unsupported)
        }
    }

    #[cfg(any(target_os = "linux", test))]
    async fn apply_audio_snapshot(&self, parsed: ParsedWpctlAudio) {
        let (vol_event, mute_event, dev_event) = {
            let mut st = self.state.lock().await;
            let was_connected = st.audio_connected;
            let recovered = st.audio_had_snapshot && !was_connected;
            let vol_changed =
                recovered || (was_connected && st.volume_percent != parsed.volume_percent);
            let mute_changed = recovered || (was_connected && st.muted != parsed.muted);
            let dev_changed = recovered
                || (was_connected
                    && (st.default_sink != parsed.default_sink
                        || st.default_source != parsed.default_source
                        || st.sinks != parsed.sinks
                        || st.sources != parsed.sources));
            if !was_connected || vol_changed || mute_changed || dev_changed {
                st.audio_gen = st.audio_gen.saturating_add(1);
            }
            st.audio_had_snapshot = true;
            st.audio_connected = true;
            st.sinks = parsed.sinks;
            st.sources = parsed.sources;
            st.default_sink = parsed.default_sink;
            st.default_source = parsed.default_source;
            st.volume_percent = parsed.volume_percent;
            st.muted = parsed.muted;
            (
                vol_changed.then_some(st.volume_percent),
                mute_changed.then_some(st.muted),
                dev_changed.then_some((st.default_sink.clone(), st.default_source.clone())),
            )
        };
        if let Some(vol) = vol_event {
            self.audio_events
                .emit("volume_changed", json!({ "volume_percent": vol }));
        }
        if let Some(muted) = mute_event {
            self.audio_events
                .emit("mute_changed", json!({ "muted": muted }));
        }
        if let Some((sink, source)) = dev_event {
            self.audio_events.emit(
                "device_changed",
                json!({ "default_sink": sink, "default_source": source }),
            );
        }
    }

    #[cfg(any(target_os = "linux", test))]
    async fn apply_net_snapshot(&self, snap: HostNetSnapshot) {
        let (conn_event, iface_event, scan_event) = {
            let mut st = self.state.lock().await;
            let was_connected = st.net_connected;
            let recovered = st.net_had_snapshot && !was_connected;
            let conn_changed = recovered || (was_connected && st.connectivity != snap.connectivity);
            let iface_changed = recovered
                || (was_connected
                    && (st.active_interfaces != snap.active_interfaces
                        || st.wifi_enabled != snap.wifi_enabled
                        || st.vpn_active != snap.vpn_active
                        || st.active_ssid != snap.active_ssid));
            let scan_done = matches!(
                (st.last_wifi_scan, snap.last_wifi_scan),
                (Some(prev), Some(next)) if next > prev
            );
            if !was_connected || conn_changed || iface_changed {
                st.net_gen = st.net_gen.saturating_add(1);
            }
            st.net_had_snapshot = true;
            st.net_connected = true;
            st.connectivity = snap.connectivity;
            st.active_interfaces = snap.active_interfaces;
            st.wifi_enabled = snap.wifi_enabled;
            st.active_ssid = snap.active_ssid;
            st.vpn_active = snap.vpn_active;
            if snap.last_wifi_scan.is_some() {
                st.last_wifi_scan = snap.last_wifi_scan;
            }
            (
                conn_changed.then_some(st.connectivity),
                iface_changed.then_some((
                    st.active_interfaces.clone(),
                    st.wifi_enabled,
                    st.vpn_active,
                )),
                scan_done,
            )
        };
        if let Some(connectivity) = conn_event {
            self.net_events.emit(
                "connectivity_changed",
                json!({ "connectivity": connectivity.as_str() }),
            );
        }
        if let Some((active_interfaces, wifi_enabled, vpn_active)) = iface_event {
            self.net_events.emit(
                "interface_changed",
                json!({
                    "active_interfaces": active_interfaces,
                    "wifi_enabled": wifi_enabled,
                    "vpn_active": vpn_active,
                }),
            );
        }
        if scan_event {
            self.net_events.emit("wifi_scan_done", json!({}));
        }
    }

    #[cfg(any(target_os = "linux", test))]
    async fn apply_power_snapshot(&self, snap: HostPowerSnapshot) {
        let (power_event, low_batt_event) = {
            let mut st = self.state.lock().await;
            let was_connected = st.power_connected;
            let recovered = st.power_had_snapshot && !was_connected;
            let changed = recovered
                || (was_connected
                    && (st.on_ac != snap.upower.on_ac
                        || st.battery_percent != snap.upower.battery_percent
                        || st.battery_state != snap.upower.state
                        || st.power_profile != snap.power_profile));
            if !was_connected || changed {
                st.power_gen = st.power_gen.saturating_add(1);
            }
            let emit_low = snap.upower.low_battery
                && (!st.low_battery_notified || st.battery_percent != snap.upower.battery_percent);
            st.low_battery_notified = snap.upower.low_battery;
            st.power_had_snapshot = true;
            st.power_connected = true;
            st.on_ac = snap.upower.on_ac;
            st.battery_percent = snap.upower.battery_percent;
            st.battery_state = snap.upower.state;
            st.time_to_empty_secs = snap.upower.time_to_empty_secs;
            st.power_profile = snap.power_profile;
            (
                changed.then_some((
                    st.on_ac,
                    st.battery_percent,
                    st.battery_state,
                    st.power_profile,
                    st.inhibitors.len(),
                )),
                emit_low.then_some(st.battery_percent),
            )
        };
        if let Some((on_ac, battery_percent, state, power_profile, inhibitor_count)) = power_event {
            self.power_events.emit(
                "power_changed",
                json!({
                    "on_ac": on_ac,
                    "battery_percent": battery_percent,
                    "state": state.as_str(),
                    "power_profile": power_profile.map(PowerProfile::as_str),
                    "inhibitor_count": inhibitor_count,
                }),
            );
        }
        if let Some(battery_percent) = low_batt_event {
            self.power_events.emit(
                "low_battery",
                json!({
                    "battery_percent": battery_percent,
                    "on_ac": false,
                }),
            );
        }
    }

    /// Spawn a lifecycle-managed background observer keeping `/mnt/sys/{audio,net,power}/events`
    /// synchronized with external system changes and `logind` `PrepareForSleep` signals.
    pub fn spawn_event_observer(
        self: &Arc<Self>,
        mut shutdown_rx: watch::Receiver<bool>,
        poll_interval: Duration,
    ) -> JoinHandle<()> {
        let backend = Arc::clone(self);
        tokio::spawn(async move {
            #[cfg(target_os = "linux")]
            {
                let interval = poll_interval.max(Duration::from_millis(50));
                loop {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                    let power_events = backend.power_events.clone();
                    let refresh_backend = Arc::clone(&backend);
                    let clean_shutdown = host_dbus::run_linux_observer_session(
                        &mut shutdown_rx,
                        interval,
                        move |active| {
                            power_events.emit("prepare_for_sleep", json!({ "active": active }));
                        },
                        move || {
                            let b = Arc::clone(&refresh_backend);
                            Box::pin(async move {
                                let _ = b.refresh_all().await;
                            })
                        },
                    )
                    .await;
                    if clean_shutdown || *shutdown_rx.borrow() {
                        break;
                    }
                    let _ = backend.refresh_all().await;
                    tokio::select! {
                        biased;
                        changed = shutdown_rx.changed() => {
                            if changed.is_err() || *shutdown_rx.borrow() {
                                break;
                            }
                        }
                        _ = tokio::time::sleep(interval) => {}
                    }
                }
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = (backend, poll_interval);
                while !*shutdown_rx.borrow() {
                    if shutdown_rx.changed().await.is_err() {
                        break;
                    }
                }
            }
        })
    }
}

#[async_trait]
impl SysHostBackend for LinuxHostBackend {
    fn events(&self, domain: SysDomain) -> SysEventLog {
        match domain {
            SysDomain::Audio => self.audio_events.clone(),
            SysDomain::Net => self.net_events.clone(),
            SysDomain::Power => self.power_events.clone(),
            _ => self.power_events.clone(),
        }
    }

    async fn audio_status(&self) -> Result<AudioStatus, ErrorCode> {
        #[cfg(target_os = "linux")]
        {
            let _ = self.refresh_audio().await;
        }
        let st = self.state.lock().await;
        Ok(AudioStatus {
            backend_connected: st.audio_connected,
            default_sink: st.default_sink.clone(),
            default_source: st.default_source.clone(),
            volume_percent: st.volume_percent,
            muted: st.muted,
            generation: st.audio_gen,
            updated_at: Utc::now().to_rfc3339(),
        })
    }

    async fn list_sink_ids(&self) -> Result<Vec<String>, ErrorCode> {
        #[cfg(target_os = "linux")]
        {
            let _ = self.refresh_audio().await;
        }
        Ok(self.state.lock().await.sinks.keys().cloned().collect())
    }

    async fn audio_sink(&self, id: &str) -> Result<AudioEndpointMeta, ErrorCode> {
        #[cfg(target_os = "linux")]
        {
            let _ = self.refresh_audio().await;
        }
        self.state
            .lock()
            .await
            .sinks
            .get(id)
            .cloned()
            .ok_or(ErrorCode::NotFound)
    }

    async fn list_source_ids(&self) -> Result<Vec<String>, ErrorCode> {
        #[cfg(target_os = "linux")]
        {
            let _ = self.refresh_audio().await;
        }
        Ok(self.state.lock().await.sources.keys().cloned().collect())
    }

    async fn audio_source(&self, id: &str) -> Result<AudioEndpointMeta, ErrorCode> {
        #[cfg(target_os = "linux")]
        {
            let _ = self.refresh_audio().await;
        }
        self.state
            .lock()
            .await
            .sources
            .get(id)
            .cloned()
            .ok_or(ErrorCode::NotFound)
    }

    async fn audio_ctl(&self, command: AudioControlCommand) -> Result<(), ErrorCode> {
        #[cfg(target_os = "linux")]
        {
            if matches!(
                command,
                AudioControlCommand::SetDefaultSink { .. }
                    | AudioControlCommand::SetDefaultSource { .. }
            ) {
                self.refresh_audio().await?;
            }
            let (sinks, sources) = {
                let st = self.state.lock().await;
                (st.sinks.clone(), st.sources.clone())
            };
            host_dbus::exec_audio_ctl(&self.wpctl_bin, &command, &sinks, &sources).await?;
            let _ = self.refresh_audio().await;
            Ok(())
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = command;
            Err(ErrorCode::Unsupported)
        }
    }

    async fn net_status(&self) -> Result<NetStatus, ErrorCode> {
        #[cfg(target_os = "linux")]
        {
            let _ = self.refresh_net().await;
        }
        let st = self.state.lock().await;
        Ok(NetStatus {
            backend_connected: st.net_connected,
            connectivity: st.connectivity,
            active_interfaces: st.active_interfaces.clone(),
            wifi_enabled: st.wifi_enabled,
            active_ssid: st.active_ssid.clone(),
            vpn_active: st.vpn_active,
            generation: st.net_gen,
            updated_at: Utc::now().to_rfc3339(),
        })
    }

    async fn net_ctl(&self, command: NetControlCommand) -> Result<(), ErrorCode> {
        #[cfg(target_os = "linux")]
        {
            let conn = host_dbus::connect_system_bus().await?;
            host_dbus::exec_net_ctl(&conn, &command).await?;
            let _ = self.refresh_net().await;
            Ok(())
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = command;
            Err(ErrorCode::Unsupported)
        }
    }

    async fn power_status(&self) -> Result<PowerStatus, ErrorCode> {
        #[cfg(target_os = "linux")]
        {
            let _ = self.refresh_power().await;
        }
        let st = self.state.lock().await;
        Ok(PowerStatus {
            backend_connected: st.power_connected,
            on_ac: st.on_ac,
            battery_percent: st.battery_percent,
            state: st.battery_state,
            time_to_empty_secs: st.time_to_empty_secs,
            power_profile: st.power_profile,
            inhibitors: st.inhibitors.values().map(|h| h.meta.clone()).collect(),
            generation: st.power_gen,
            updated_at: Utc::now().to_rfc3339(),
        })
    }

    async fn power_ctl(&self, command: PowerControlCommand) -> Result<(), ErrorCode> {
        #[cfg(target_os = "linux")]
        {
            let _ctl_guard = self.power_ctl_lock.lock().await;
            match command {
                PowerControlCommand::SetProfile(profile) => {
                    let conn = host_dbus::connect_system_bus().await?;
                    host_dbus::exec_power_profile(&conn, profile).await?;
                    let _ = self.refresh_power().await;
                    Ok(())
                }
                PowerControlCommand::Inhibit { reason } => {
                    {
                        let st = self.state.lock().await;
                        if st.inhibitors.len() >= MAX_POWER_INHIBITORS {
                            return Err(ErrorCode::RateLimited);
                        }
                    }
                    let conn = host_dbus::connect_system_bus().await?;
                    let fd = host_dbus::exec_logind_inhibit(&conn, &reason).await?;
                    let (id, count) = {
                        let mut st = self.state.lock().await;
                        if st.inhibitors.len() >= MAX_POWER_INHIBITORS {
                            return Err(ErrorCode::RateLimited);
                        }
                        st.next_inhibitor_seq = st.next_inhibitor_seq.saturating_add(1);
                        let id = format!("inh-{}", st.next_inhibitor_seq);
                        let meta = PowerInhibitor {
                            id: id.clone(),
                            reason,
                            acquired_at: Utc::now().to_rfc3339(),
                        };
                        st.inhibitors
                            .insert(id.clone(), HeldInhibitor { meta, _fd: fd });
                        st.power_gen = st.power_gen.saturating_add(1);
                        (id, st.inhibitors.len())
                    };
                    self.power_events.emit(
                        "power_changed",
                        json!({
                            "inhibitor_added": id,
                            "inhibitor_count": count,
                        }),
                    );
                    Ok(())
                }
                PowerControlCommand::Uninhibit { id } => {
                    let count = {
                        let mut st = self.state.lock().await;
                        let Some(_released) = st.inhibitors.remove(&id) else {
                            return Err(ErrorCode::NotFound);
                        };
                        st.power_gen = st.power_gen.saturating_add(1);
                        st.inhibitors.len()
                    };
                    self.power_events.emit(
                        "power_changed",
                        json!({
                            "inhibitor_removed": id,
                            "inhibitor_count": count,
                        }),
                    );
                    Ok(())
                }
                PowerControlCommand::Lock => {
                    let conn = host_dbus::connect_system_bus().await?;
                    host_dbus::exec_logind_lock(&conn).await
                }
                PowerControlCommand::Suspend => {
                    let conn = host_dbus::connect_system_bus().await?;
                    host_dbus::exec_logind_suspend(&conn).await
                }
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (command, MAX_POWER_INHIBITORS);
            Err(ErrorCode::Unsupported)
        }
    }
}

/// Live Unix-socket `aP` service exporting all 3 system-host domains (`sys-audio.sock`,
/// `sys-net.sock`, `sys-power.sock`).
#[cfg(unix)]
pub struct AlanSysHostService {
    socket_dir: PathBuf,
    shutdown_tx: watch::Sender<bool>,
    accept_tasks: Vec<JoinHandle<()>>,
}

#[cfg(unix)]
impl AlanSysHostService {
    /// Bind all 3 system-host `aP` Unix sockets (`0600`) inside `socket_dir` (`0700`).
    pub fn bind<B: SysHostBackend + 'static>(
        socket_dir: PathBuf,
        backend: Arc<B>,
        policy: SysMountPolicy,
    ) -> Result<Self> {
        use std::os::unix::fs::{FileTypeExt, PermissionsExt};

        if let Ok(meta) = std::fs::symlink_metadata(&socket_dir) {
            anyhow::ensure!(
                meta.file_type().is_dir(),
                "refusing to bind sysfs host sockets in non-directory {}",
                socket_dir.display()
            );
        } else {
            std::fs::create_dir_all(&socket_dir)
                .with_context(|| format!("create sysfs socket dir {}", socket_dir.display()))?;
        }
        std::fs::set_permissions(&socket_dir, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("chmod 0700 {}", socket_dir.display()))?;

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let mut accept_tasks = Vec::with_capacity(SysDomain::HOST_DOMAINS.len());

        for domain in SysDomain::HOST_DOMAINS {
            let sock_path = socket_dir.join(domain.socket_filename());
            if let Ok(meta) = std::fs::symlink_metadata(&sock_path) {
                anyhow::ensure!(
                    meta.file_type().is_socket(),
                    "refusing to replace non-socket path {}",
                    sock_path.display()
                );
                std::fs::remove_file(&sock_path)?;
            }
            let listener = UnixListener::bind(&sock_path)
                .with_context(|| format!("bind {}", sock_path.display()))?;
            std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600))
                .with_context(|| format!("chmod 0600 {}", sock_path.display()))?;
            let mut rx = shutdown_rx.clone();
            let domain_backend = Arc::clone(&backend);
            let task = tokio::spawn(async move {
                let mut client_tasks: JoinSet<()> = JoinSet::new();
                loop {
                    tokio::select! {
                        biased;
                        changed = rx.changed() => {
                            if changed.is_err() || *rx.borrow() {
                                break;
                            }
                        }
                        Some(_) = client_tasks.join_next(), if !client_tasks.is_empty() => {}
                        accepted = listener.accept() => {
                            let (stream, _) = match accepted {
                                Ok(conn) => conn,
                                Err(_) => {
                                    tokio::time::sleep(Duration::from_millis(25)).await;
                                    continue;
                                }
                            };
                            // Dedicated `SysDomainFs` per Unix client so concurrent sessions
                            // never collide on `aP` fid namespaces while sharing one backend.
                            let srv: Arc<dyn FileServer> = match domain {
                                SysDomain::Audio => Arc::new(SysDomainFs::new(
                                    Arc::new(SysAudioDomain::new(Arc::clone(&domain_backend))),
                                    policy,
                                )),
                                SysDomain::Net => Arc::new(SysDomainFs::new(
                                    Arc::new(SysNetDomain::new(Arc::clone(&domain_backend))),
                                    policy,
                                )),
                                SysDomain::Power => Arc::new(SysDomainFs::new(
                                    Arc::new(SysPowerDomain::new(Arc::clone(&domain_backend))),
                                    policy,
                                )),
                                _ => continue,
                            };
                            let mut client_rx = rx.clone();
                            client_tasks.spawn(async move {
                                let (read_half, write_half) = stream.into_split();
                                let serve =
                                    export_file_server(srv, BufReader::new(read_half), write_half);
                                tokio::select! {
                                    biased;
                                    _ = async {
                                        while !*client_rx.borrow() {
                                            if client_rx.changed().await.is_err() {
                                                break;
                                            }
                                        }
                                    } => {}
                                    _ = serve => {}
                                }
                            });
                        }
                    }
                }
                client_tasks.abort_all();
                while client_tasks.join_next().await.is_some() {}
            });
            accept_tasks.push(task);
        }

        Ok(Self {
            socket_dir,
            shutdown_tx,
            accept_tasks,
        })
    }

    /// Return the bound Unix socket path for `domain`.
    pub fn socket_path(&self, domain: SysDomain) -> PathBuf {
        self.socket_dir.join(domain.socket_filename())
    }

    /// Gracefully stop all socket acceptors and remove the exported socket files.
    pub async fn shutdown(mut self) {
        let _ = self.shutdown_tx.send(true);
        for task in self.accept_tasks.drain(..) {
            let _ = task.await;
        }
        self.cleanup_sockets();
    }

    fn cleanup_sockets(&self) {
        use std::os::unix::fs::FileTypeExt;
        for domain in SysDomain::HOST_DOMAINS {
            let path = self.socket_path(domain);
            if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_socket()) {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

#[cfg(unix)]
impl Drop for AlanSysHostService {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        for task in &self.accept_tasks {
            task.abort();
        }
        self.cleanup_sockets();
    }
}

#[cfg(test)]
#[path = "host_linux_tests.rs"]
mod unit_tests;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

#[cfg(unix)]
use alan_ap::ImportedFileServer;
use alan_ap::{ErrorCode, Fid, FileServer, OpenMode};
use async_trait::async_trait;
use serde_json::json;
#[cfg(unix)]
use tokio::io::BufReader;
#[cfg(unix)]
use tokio::net::{
    UnixStream,
    unix::{OwnedReadHalf, OwnedWriteHalf},
};
use tokio::sync::Mutex;

use super::host::{
    AudioControlCommand, AudioEndpointMeta, AudioStatus, HostDomainServers,
    MAX_INHIBITOR_REASON_BYTES, MAX_POWER_INHIBITORS, NetConnectivity, NetControlCommand,
    NetStatus, PowerBatteryState, PowerControlCommand, PowerInhibitor, PowerProfile, PowerStatus,
    SysHostBackend, sanitize_inhibitor_reason,
};
#[cfg(unix)]
use super::host_linux::AlanSysHostService;
use super::host_linux::{
    extract_nm_profile_identity_from_strings, map_nm_connectivity, map_upower_device_state,
    parse_nm_ssid_bytes, parse_upower_snapshot, parse_wpctl_get_volume, parse_wpctl_status,
};
use super::tests::{ap_read_all, ap_write_ctl};
use super::{SysDomain, SysEvent, SysEventLog, SysMountPolicy};

struct MockHostState {
    audio_gen: u64,
    sinks: BTreeMap<String, AudioEndpointMeta>,
    sources: BTreeMap<String, AudioEndpointMeta>,
    default_sink: Option<String>,
    default_source: Option<String>,
    volume_percent: Option<u8>,
    muted: Option<bool>,

    net_gen: u64,
    connectivity: NetConnectivity,
    active_interfaces: Vec<String>,
    wifi_enabled: bool,
    active_ssid: Option<String>,
    vpn_active: bool,
    saved_profiles: Vec<String>,
    // Simulated host-side secrets that MUST NEVER be projected through `/mnt/sys/net`.
    _wifi_psk_secret: String,
    _vpn_private_key_secret: String,

    power_gen: u64,
    on_ac: bool,
    battery_percent: Option<u8>,
    battery_state: PowerBatteryState,
    time_to_empty_secs: Option<u64>,
    power_profile: Option<PowerProfile>,
    next_inh: u64,
    inhibitors: BTreeMap<String, PowerInhibitor>,
    lock_calls: u32,
    suspend_calls: u32,
}

fn mock_endpoint(
    id: &str,
    name: &str,
    is_default: bool,
    vol: u8,
    muted: bool,
) -> (String, AudioEndpointMeta) {
    (
        id.into(),
        AudioEndpointMeta {
            id: id.into(),
            name: name.into(),
            is_default,
            volume_percent: Some(vol),
            muted: Some(muted),
        },
    )
}

impl MockHostState {
    fn new() -> Self {
        let sinks = BTreeMap::from([
            mock_endpoint("47", "Built-in Audio Analog Stereo", true, 45, false),
            mock_endpoint("52", "USB-C Headphones", false, 80, true),
        ]);
        let sources = BTreeMap::from([
            mock_endpoint("48", "Built-in Mic", true, 100, false),
            mock_endpoint("53", "USB Mic", false, 65, false),
        ]);

        Self {
            audio_gen: 1,
            sinks,
            sources,
            default_sink: Some("47".into()),
            default_source: Some("48".into()),
            volume_percent: Some(45),
            muted: Some(false),

            net_gen: 1,
            connectivity: NetConnectivity::Full,
            active_interfaces: vec!["wlan0".into()],
            wifi_enabled: true,
            active_ssid: Some("AlanLab-5G".into()),
            vpn_active: false,
            saved_profiles: vec!["AlanLab-5G".into(), "Office WiFi 5G".into()],
            _wifi_psk_secret: "SUPER_SECRET_WIFI_PSK_998877".into(),
            _vpn_private_key_secret: "BEGIN_WIREGUARD_PRIVATE_KEY_SECRET".into(),

            power_gen: 1,
            on_ac: false,
            battery_percent: Some(84),
            battery_state: PowerBatteryState::Discharging,
            time_to_empty_secs: Some(14_400),
            power_profile: Some(PowerProfile::Balanced),
            next_inh: 0,
            inhibitors: BTreeMap::new(),
            lock_calls: 0,
            suspend_calls: 0,
        }
    }
}

struct MockHostBackend {
    state: Mutex<MockHostState>,
    audio_events: SysEventLog,
    net_events: SysEventLog,
    power_events: SysEventLog,
}

impl MockHostBackend {
    fn new() -> Self {
        Self {
            state: Mutex::new(MockHostState::new()),
            audio_events: SysEventLog::new(SysDomain::Audio),
            net_events: SysEventLog::new(SysDomain::Net),
            power_events: SysEventLog::new(SysDomain::Power),
        }
    }
}

#[async_trait]
impl SysHostBackend for MockHostBackend {
    fn events(&self, domain: SysDomain) -> SysEventLog {
        match domain {
            SysDomain::Audio => self.audio_events.clone(),
            SysDomain::Net => self.net_events.clone(),
            SysDomain::Power => self.power_events.clone(),
            _ => self.power_events.clone(),
        }
    }

    async fn audio_status(&self) -> Result<AudioStatus, ErrorCode> {
        let st = self.state.lock().await;
        Ok(AudioStatus {
            backend_connected: true,
            default_sink: st.default_sink.clone(),
            default_source: st.default_source.clone(),
            volume_percent: st.volume_percent,
            muted: st.muted,
            generation: st.audio_gen,
            updated_at: "2026-12-30T10:00:00Z".into(),
        })
    }

    async fn list_sink_ids(&self) -> Result<Vec<String>, ErrorCode> {
        Ok(self.state.lock().await.sinks.keys().cloned().collect())
    }

    async fn audio_sink(&self, id: &str) -> Result<AudioEndpointMeta, ErrorCode> {
        self.state
            .lock()
            .await
            .sinks
            .get(id)
            .cloned()
            .ok_or(ErrorCode::NotFound)
    }

    async fn list_source_ids(&self) -> Result<Vec<String>, ErrorCode> {
        Ok(self.state.lock().await.sources.keys().cloned().collect())
    }

    async fn audio_source(&self, id: &str) -> Result<AudioEndpointMeta, ErrorCode> {
        self.state
            .lock()
            .await
            .sources
            .get(id)
            .cloned()
            .ok_or(ErrorCode::NotFound)
    }

    async fn audio_ctl(&self, command: AudioControlCommand) -> Result<(), ErrorCode> {
        let mut st = self.state.lock().await;
        let (kind, data) = match command {
            AudioControlCommand::SetVolume { percent } => {
                st.volume_percent = Some(percent);
                ("volume_changed", json!({ "volume_percent": percent }))
            }
            AudioControlCommand::Mute => {
                st.muted = Some(true);
                ("mute_changed", json!({ "muted": true }))
            }
            AudioControlCommand::Unmute => {
                st.muted = Some(false);
                ("mute_changed", json!({ "muted": false }))
            }
            AudioControlCommand::ToggleMute => {
                let next = !st.muted.unwrap_or(false);
                st.muted = Some(next);
                ("mute_changed", json!({ "muted": next }))
            }
            AudioControlCommand::SetDefaultSink { id } => {
                if !st.sinks.contains_key(&id) {
                    return Err(ErrorCode::NotFound);
                }
                for (k, meta) in &mut st.sinks {
                    meta.is_default = k == &id;
                }
                st.default_sink = Some(id.clone());
                (
                    "device_changed",
                    json!({ "default_sink": id, "default_source": st.default_source }),
                )
            }
            AudioControlCommand::SetDefaultSource { id } => {
                if !st.sources.contains_key(&id) {
                    return Err(ErrorCode::NotFound);
                }
                for (k, meta) in &mut st.sources {
                    meta.is_default = k == &id;
                }
                st.default_source = Some(id.clone());
                (
                    "device_changed",
                    json!({ "default_sink": st.default_sink, "default_source": id }),
                )
            }
        };
        st.audio_gen += 1;
        drop(st);
        self.audio_events.emit(kind, data);
        Ok(())
    }

    async fn net_status(&self) -> Result<NetStatus, ErrorCode> {
        let st = self.state.lock().await;
        Ok(NetStatus {
            backend_connected: true,
            connectivity: st.connectivity,
            active_interfaces: st.active_interfaces.clone(),
            wifi_enabled: st.wifi_enabled,
            active_ssid: st.active_ssid.clone(),
            vpn_active: st.vpn_active,
            generation: st.net_gen,
            updated_at: "2026-12-30T10:00:00Z".into(),
        })
    }

    async fn net_ctl(&self, command: NetControlCommand) -> Result<(), ErrorCode> {
        let mut st = self.state.lock().await;
        let emit_conn = match command {
            NetControlCommand::Wifi { enabled } => {
                st.wifi_enabled = enabled;
                if !enabled {
                    st.active_ssid = None;
                    st.connectivity = NetConnectivity::None;
                    st.active_interfaces.retain(|i| i != "wlan0");
                }
                true
            }
            NetControlCommand::Connect { saved_profile } => {
                if !st.saved_profiles.iter().any(|p| p == &saved_profile) {
                    return Err(ErrorCode::NotFound);
                }
                st.wifi_enabled = true;
                st.active_ssid = Some(saved_profile);
                st.connectivity = NetConnectivity::Full;
                if !st.active_interfaces.iter().any(|i| i == "wlan0") {
                    st.active_interfaces.push("wlan0".into());
                }
                true
            }
            NetControlCommand::Disconnect { iface } => {
                if !st.active_interfaces.iter().any(|i| i == &iface) {
                    return Err(ErrorCode::NotFound);
                }
                st.active_interfaces.retain(|i| i != &iface);
                if iface == "wlan0" {
                    st.active_ssid = None;
                }
                if st.active_interfaces.is_empty() {
                    st.connectivity = NetConnectivity::None;
                }
                false
            }
        };
        st.net_gen += 1;
        let (connectivity, ifaces, wifi, vpn) = (
            st.connectivity,
            st.active_interfaces.clone(),
            st.wifi_enabled,
            st.vpn_active,
        );
        drop(st);
        if emit_conn {
            self.net_events.emit(
                "connectivity_changed",
                json!({ "connectivity": connectivity.as_str() }),
            );
        }
        self.net_events.emit(
            "interface_changed",
            json!({ "active_interfaces": ifaces, "wifi_enabled": wifi, "vpn_active": vpn }),
        );
        Ok(())
    }

    async fn power_status(&self) -> Result<PowerStatus, ErrorCode> {
        let st = self.state.lock().await;
        Ok(PowerStatus {
            backend_connected: true,
            on_ac: st.on_ac,
            battery_percent: st.battery_percent,
            state: st.battery_state,
            time_to_empty_secs: st.time_to_empty_secs,
            power_profile: st.power_profile,
            inhibitors: st.inhibitors.values().cloned().collect(),
            generation: st.power_gen,
            updated_at: "2026-12-30T10:00:00Z".into(),
        })
    }

    async fn power_ctl(&self, command: PowerControlCommand) -> Result<(), ErrorCode> {
        let mut st = self.state.lock().await;
        match command {
            PowerControlCommand::SetProfile(profile) => {
                st.power_profile = Some(profile);
                st.power_gen += 1;
                let count = st.inhibitors.len();
                drop(st);
                self.power_events.emit(
                    "power_changed",
                    json!({
                        "power_profile": profile.as_str(),
                        "inhibitor_count": count,
                    }),
                );
            }
            PowerControlCommand::Inhibit { reason } => {
                if st.inhibitors.len() >= MAX_POWER_INHIBITORS {
                    return Err(ErrorCode::RateLimited);
                }
                st.next_inh += 1;
                let id = format!("inh-{}", st.next_inh);
                st.inhibitors.insert(
                    id.clone(),
                    PowerInhibitor {
                        id: id.clone(),
                        reason,
                        acquired_at: "2026-12-30T10:00:00Z".into(),
                    },
                );
                st.power_gen += 1;
                let count = st.inhibitors.len();
                drop(st);
                self.power_events.emit(
                    "power_changed",
                    json!({ "inhibitor_added": id, "inhibitor_count": count }),
                );
            }
            PowerControlCommand::Uninhibit { id } => {
                if st.inhibitors.remove(&id).is_none() {
                    return Err(ErrorCode::NotFound);
                }
                st.power_gen += 1;
                let count = st.inhibitors.len();
                drop(st);
                self.power_events.emit(
                    "power_changed",
                    json!({ "inhibitor_removed": id, "inhibitor_count": count }),
                );
            }
            PowerControlCommand::Lock => {
                st.lock_calls += 1;
            }
            PowerControlCommand::Suspend => {
                st.suspend_calls += 1;
            }
        }
        Ok(())
    }
}

#[tokio::test]
async fn ro_and_unprivileged_host_mounts_fail_closed_at_ap_boundary() {
    let backend = Arc::new(MockHostBackend::new());
    let ro = HostDomainServers::build(Arc::clone(&backend), SysMountPolicy::read_only());

    // `:ro` mounts MUST reject `ctl` at `open` with `ErrorCode::NoAccess` across all 3 host domains.
    assert_eq!(
        ap_write_ctl(ro.audio.as_ref(), &["ctl"], "mute").await,
        Err(ErrorCode::NoAccess)
    );
    assert_eq!(
        ap_write_ctl(ro.net.as_ref(), &["ctl"], "wifi off").await,
        Err(ErrorCode::NoAccess)
    );
    assert_eq!(
        ap_write_ctl(ro.power.as_ref(), &["ctl"], "profile balanced").await,
        Err(ErrorCode::NoAccess)
    );
    assert_eq!(
        ap_write_ctl(ro.power.as_ref(), &["ctl"], "lock").await,
        Err(ErrorCode::NoAccess)
    );

    // Non-privileged `:rw` mount allows standard verbs but MUST reject `lock` and `suspend`.
    let rw = HostDomainServers::build(Arc::clone(&backend), SysMountPolicy::read_write());
    for verb in ["lock", "suspend"] {
        assert_eq!(
            ap_write_ctl(rw.power.as_ref(), &["ctl"], verb).await,
            Err(ErrorCode::NoAccess)
        );
    }
    for verb in ["profile performance", "inhibit remote session"] {
        assert_eq!(
            ap_write_ctl(rw.power.as_ref(), &["ctl"], verb).await,
            Ok(())
        );
    }
    assert_eq!(backend.state.lock().await.lock_calls, 0);
    assert_eq!(backend.state.lock().await.suspend_calls, 0);

    // Privileged shell mount authorizes `lock` and `suspend`.
    let shell = HostDomainServers::build(Arc::clone(&backend), SysMountPolicy::privileged_shell());
    for verb in ["lock", "suspend"] {
        assert_eq!(
            ap_write_ctl(shell.power.as_ref(), &["ctl"], verb).await,
            Ok(())
        );
    }
    assert_eq!(backend.state.lock().await.lock_calls, 1);
    assert_eq!(backend.state.lock().await.suspend_calls, 1);
}

#[tokio::test]
async fn power_inhibitor_lifecycle_sanitization_and_cap_enforced() {
    let backend = Arc::new(MockHostBackend::new());
    let rw = HostDomainServers::build(Arc::clone(&backend), SysMountPolicy::read_write());

    // Sanitization & bounds validation.
    assert_eq!(
        sanitize_inhibitor_reason("  remote   build  "),
        Ok("remote build".to_string())
    );
    assert_eq!(sanitize_inhibitor_reason("   "), Err(ErrorCode::BadRequest));
    assert_eq!(
        sanitize_inhibitor_reason("escape\x1b[31m"),
        Err(ErrorCode::BadRequest)
    );
    let too_long = "x".repeat(MAX_INHIBITOR_REASON_BYTES + 1);
    assert_eq!(
        sanitize_inhibitor_reason(&too_long),
        Err(ErrorCode::BadRequest)
    );
    assert_eq!(
        ap_write_ctl(rw.power.as_ref(), &["ctl"], &format!("inhibit {too_long}")).await,
        Err(ErrorCode::BadRequest)
    );
    assert_eq!(
        ap_write_ctl(rw.power.as_ref(), &["ctl"], "inhibit bad\x07bell").await,
        Err(ErrorCode::BadRequest)
    );

    // Acquire up to `MAX_POWER_INHIBITORS` (64), verify 65th is rejected with `RateLimited`.
    for idx in 0..MAX_POWER_INHIBITORS {
        ap_write_ctl(
            rw.power.as_ref(),
            &["ctl"],
            &format!("inhibit   lease   {idx}  "),
        )
        .await
        .unwrap_or_else(|e| panic!("inhibit #{idx} failed: {e:?}"));
    }
    assert_eq!(
        ap_write_ctl(rw.power.as_ref(), &["ctl"], "inhibit overflow").await,
        Err(ErrorCode::RateLimited)
    );

    let status: PowerStatus = serde_json::from_slice(
        &ap_read_all(rw.power.as_ref(), &["status"])
            .await
            .unwrap_or_else(|e| panic!("read power status: {e:?}")),
    )
    .unwrap_or_else(|e| panic!("parse power status: {e}"));
    assert_eq!(status.inhibitors.len(), MAX_POWER_INHIBITORS);
    assert_eq!(status.inhibitors[0].reason, "lease 0");

    // Releasing an unknown ID fails with `NotFound`; releasing a valid ID frees capacity.
    assert_eq!(
        ap_write_ctl(rw.power.as_ref(), &["ctl"], "uninhibit inh-9999").await,
        Err(ErrorCode::NotFound)
    );
    let first_id = status.inhibitors[0].id.clone();
    assert_eq!(
        ap_write_ctl(
            rw.power.as_ref(),
            &["ctl"],
            &format!("uninhibit {first_id}")
        )
        .await,
        Ok(())
    );
    assert_eq!(
        ap_write_ctl(rw.power.as_ref(), &["ctl"], "inhibit recovered").await,
        Ok(())
    );
}

#[cfg(unix)]
type UnixApClient = ImportedFileServer<BufReader<OwnedReadHalf>, OwnedWriteHalf>;

#[cfg(unix)]
async fn connect_ap(path: std::path::PathBuf) -> UnixApClient {
    let stream = UnixStream::connect(&path)
        .await
        .unwrap_or_else(|e| panic!("connect {}: {e}", path.display()));
    let (r, w) = stream.into_split();
    ImportedFileServer::new(BufReader::new(r), w)
}

#[cfg(unix)]
async fn open_events(client: &dyn FileServer) -> Fid {
    let fid = Fid::fresh();
    client
        .walk(Fid::ROOT, fid, &["events".into()])
        .await
        .unwrap_or_else(|e| panic!("walk events: {e:?}"));
    client
        .open(fid, OpenMode::Read)
        .await
        .unwrap_or_else(|e| panic!("open events: {e:?}"));
    fid
}

#[cfg(unix)]
#[tokio::test]
async fn host_unix_socket_ap_wire_roundtrip_events_and_concurrent_clients() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
    let sys_dir = dir.path().join("sys-host");
    let backend = Arc::new(MockHostBackend::new());
    let service = AlanSysHostService::bind(
        sys_dir.clone(),
        Arc::clone(&backend),
        SysMountPolicy::privileged_shell(),
    )
    .unwrap_or_else(|e| panic!("bind sys host: {e}"));

    // Verify 0700 directory and 0600 socket permissions across all 3 domains.
    let dir_mode = std::fs::metadata(&sys_dir)
        .unwrap_or_else(|e| panic!("stat dir: {e}"))
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dir_mode, 0o700);
    for domain in SysDomain::HOST_DOMAINS {
        let sock_mode = std::fs::metadata(service.socket_path(domain))
            .unwrap_or_else(|e| panic!("stat sock {domain:?}: {e}"))
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(sock_mode, 0o600);
    }

    // --- 1. /mnt/sys/audio over Unix-socket `aP` ---
    let audio_client = connect_ap(service.socket_path(SysDomain::Audio)).await;
    assert_eq!(
        ap_read_all(&audio_client, &["volume"])
            .await
            .unwrap_or_else(|e| panic!("read volume: {e:?}")),
        b"45\n"
    );
    assert_eq!(
        ap_read_all(&audio_client, &["muted"])
            .await
            .unwrap_or_else(|e| panic!("read muted: {e:?}")),
        b"false\n"
    );
    let sinks_listing = String::from_utf8(
        ap_read_all(&audio_client, &["sinks"])
            .await
            .unwrap_or_else(|e| panic!("list sinks: {e:?}")),
    )
    .unwrap_or_default();
    assert_eq!(sinks_listing, "47.json\n52.json");

    let sink47: AudioEndpointMeta = serde_json::from_slice(
        &ap_read_all(&audio_client, &["sinks", "47.json"])
            .await
            .unwrap_or_else(|e| panic!("read sink 47: {e:?}")),
    )
    .unwrap_or_else(|e| panic!("parse sink 47: {e}"));
    assert_eq!(sink47.id, "47");
    assert!(sink47.is_default);
    assert_eq!(
        ap_read_all(&audio_client, &["sinks", "47"]).await,
        Err(ErrorCode::NotFound)
    );
    assert_eq!(
        ap_read_all(&audio_client, &["sinks", "999.json"]).await,
        Err(ErrorCode::NotFound)
    );

    // Concurrent client on the SAME audio socket uses identical `Fid::new(1)` without collision.
    let audio_client_b = connect_ap(service.socket_path(SysDomain::Audio)).await;
    let shared_fid = Fid::new(1);
    audio_client
        .walk(Fid::ROOT, shared_fid, &["volume".into()])
        .await
        .unwrap_or_else(|e| panic!("client A walk Fid(1): {e:?}"));
    audio_client_b
        .walk(Fid::ROOT, shared_fid, &["sources".into()])
        .await
        .unwrap_or_else(|e| panic!("client B walk Fid(1): {e:?}"));
    audio_client
        .open(shared_fid, OpenMode::Read)
        .await
        .unwrap_or_else(|e| panic!("client A open Fid(1): {e:?}"));
    audio_client_b
        .open(shared_fid, OpenMode::Read)
        .await
        .unwrap_or_else(|e| panic!("client B open Fid(1): {e:?}"));
    let a_bytes = audio_client
        .read(shared_fid, 0, 1024)
        .await
        .unwrap_or_else(|e| panic!("client A read Fid(1): {e:?}"));
    let b_bytes = audio_client_b
        .read(shared_fid, 0, 1024)
        .await
        .unwrap_or_else(|e| panic!("client B read Fid(1): {e:?}"));
    assert_eq!(a_bytes, b"45\n");
    assert_eq!(String::from_utf8_lossy(&b_bytes), "48.json\n53.json");
    let _ = audio_client.clunk(shared_fid).await;
    let _ = audio_client_b.clunk(shared_fid).await;

    // Audio ctl verbs + offset-resumable `events` stream.
    assert_eq!(
        ap_write_ctl(&audio_client, &["ctl"], "set-volume 105").await,
        Err(ErrorCode::BadRequest)
    );
    for cmd in [
        "set-volume 72",
        "toggle-mute",
        "set-default-sink 52",
        "set-default-source 53",
    ] {
        assert_eq!(ap_write_ctl(&audio_client, &["ctl"], cmd).await, Ok(()));
    }
    assert_eq!(
        ap_read_all(&audio_client, &["volume"])
            .await
            .unwrap_or_else(|e| panic!("read updated volume: {e:?}")),
        b"72\n"
    );
    assert_eq!(
        ap_read_all(&audio_client, &["muted"])
            .await
            .unwrap_or_else(|e| panic!("read updated muted: {e:?}")),
        b"true\n"
    );

    let aev_fid = open_events(&audio_client).await;
    let chunk1 = String::from_utf8(
        audio_client
            .read(aev_fid, 0, 8192)
            .await
            .unwrap_or_else(|e| panic!("read audio events: {e:?}")),
    )
    .unwrap_or_default();
    assert!(
        chunk1.contains("volume_changed")
            && chunk1.contains("mute_changed")
            && chunk1.contains("device_changed"),
        "got: {chunk1}"
    );
    let next_off = chunk1.len() as u64;
    let backend_for_unmute = Arc::clone(&backend);
    let unmute_task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let _ = backend_for_unmute
            .audio_ctl(AudioControlCommand::Unmute)
            .await;
    });
    let chunk2 = tokio::time::timeout(
        Duration::from_secs(2),
        audio_client.read(aev_fid, next_off, 4096),
    )
    .await
    .unwrap_or_else(|_| panic!("timeout resuming audio events"))
    .unwrap_or_else(|e| panic!("read resumed audio event: {e:?}"));
    let _ = unmute_task.await;
    let ev: SysEvent = serde_json::from_str(String::from_utf8_lossy(&chunk2).trim())
        .unwrap_or_else(|e| panic!("parse resumed audio event: {e}"));
    assert_eq!(ev.domain, "audio");
    assert_eq!(ev.kind, "mute_changed");
    assert_eq!(ev.data["muted"], false);
    let _ = audio_client.clunk(aev_fid).await;

    // --- 2. /mnt/sys/net over Unix-socket `aP` (zero secret leakage) ---
    let net_client = connect_ap(service.socket_path(SysDomain::Net)).await;
    let net_status_raw = String::from_utf8(
        ap_read_all(&net_client, &["status"])
            .await
            .unwrap_or_else(|e| panic!("read net status: {e:?}")),
    )
    .unwrap_or_default();
    assert!(!net_status_raw.contains("SUPER_SECRET_WIFI_PSK_998877"));
    assert!(!net_status_raw.contains("BEGIN_WIREGUARD_PRIVATE_KEY_SECRET"));
    let net_st: NetStatus =
        serde_json::from_str(&net_status_raw).unwrap_or_else(|e| panic!("parse NetStatus: {e}"));
    assert_eq!(net_st.connectivity, NetConnectivity::Full);
    assert_eq!(net_st.active_ssid.as_deref(), Some("AlanLab-5G"));

    assert_eq!(
        ap_write_ctl(&net_client, &["ctl"], "connect Office WiFi 5G").await,
        Ok(())
    );
    assert_eq!(
        ap_write_ctl(&net_client, &["ctl"], "connect UnknownProfile").await,
        Err(ErrorCode::NotFound)
    );
    assert_eq!(
        ap_write_ctl(&net_client, &["ctl"], "disconnect wlan0").await,
        Ok(())
    );
    assert_eq!(
        ap_write_ctl(&net_client, &["ctl"], "wifi off").await,
        Ok(())
    );
    backend.net_events.emit("wifi_scan_done", json!({}));

    let nev_fid = open_events(&net_client).await;
    let net_events_text = String::from_utf8(
        net_client
            .read(nev_fid, 0, 8192)
            .await
            .unwrap_or_else(|e| panic!("read net events: {e:?}")),
    )
    .unwrap_or_default();
    assert!(
        net_events_text.contains("connectivity_changed")
            && net_events_text.contains("interface_changed")
            && net_events_text.contains("wifi_scan_done"),
        "got: {net_events_text}"
    );
    assert!(!net_events_text.contains("SUPER_SECRET_WIFI_PSK_998877"));
    assert!(!net_events_text.contains("BEGIN_WIREGUARD_PRIVATE_KEY_SECRET"));
    let _ = net_client.clunk(nev_fid).await;

    // --- 3. /mnt/sys/power over Unix-socket `aP` ---
    let power_client = connect_ap(service.socket_path(SysDomain::Power)).await;
    assert_eq!(
        ap_read_all(&power_client, &["battery"])
            .await
            .unwrap_or_else(|e| panic!("read battery: {e:?}")),
        b"84\n"
    );

    // Desktop AC-only (no battery) MUST project `"ac\n"`.
    {
        let mut st = backend.state.lock().await;
        st.on_ac = true;
        st.battery_percent = None;
        st.battery_state = PowerBatteryState::AcOnly;
    }
    assert_eq!(
        ap_read_all(&power_client, &["battery"])
            .await
            .unwrap_or_else(|e| panic!("read ac battery leaf: {e:?}")),
        b"ac\n"
    );

    assert_eq!(
        ap_write_ctl(&power_client, &["ctl"], "profile power-saver").await,
        Ok(())
    );
    assert_eq!(
        ap_write_ctl(&power_client, &["ctl"], "inhibit remote reachability").await,
        Ok(())
    );
    backend
        .power_events
        .emit("prepare_for_sleep", json!({ "active": true }));
    backend.power_events.emit(
        "low_battery",
        json!({ "battery_percent": 12, "on_ac": false }),
    );

    let pev_fid = open_events(&power_client).await;
    let power_events_text = String::from_utf8(
        power_client
            .read(pev_fid, 0, 8192)
            .await
            .unwrap_or_else(|e| panic!("read power events: {e:?}")),
    )
    .unwrap_or_default();
    assert!(
        power_events_text.contains("power_changed")
            && power_events_text.contains("prepare_for_sleep")
            && power_events_text.contains("low_battery"),
        "got: {power_events_text}"
    );
    let _ = power_client.clunk(pev_fid).await;

    let sock_paths: Vec<_> = SysDomain::HOST_DOMAINS
        .iter()
        .map(|d| service.socket_path(*d))
        .collect();
    service.shutdown().await;
    for path in sock_paths {
        assert!(!path.exists(), "socket not cleaned up: {}", path.display());
    }
}

#[test]
fn parses_wpctl_status_and_get_volume_cross_platform() {
    let sample = r#"
PipeWire 'pipewire-0' [1.2.7, morris@alan-os, cookie:123456]
 └─ Clients:
        32. WirePlumber                         [1.2.7, morris@alan-os, pid:100]

Audio
 ├─ Devices:
 │      42. Built-in Audio                      [alsa]
 │
 ├─ Sinks:
 │  *   47. Built-in Audio Analog Stereo        [vol: 0.45]
 │      52. USB-C Headphones                    [vol: 0.80 MUTED]
 │
 ├─ Sources:
 │  *   48. Built-in Audio Digital Microphone   [vol: 1.00]
 │      53. USB Mic                             [vol: 0.65 MUTED]
 │
 ├─ Filters:
 │
 └─ Streams:
        90. Firefox                             [active]

Video
 ├─ Devices:
 │      70. Integrated Camera                   [v4l2]
 ├─ Sinks:
 │  *   99. Bogus Video Sink                    [vol: 0.50]
"#;

    let parsed = parse_wpctl_status(sample);
    assert_eq!(parsed.default_sink.as_deref(), Some("47"));
    assert_eq!(parsed.default_source.as_deref(), Some("48"));
    assert_eq!(parsed.volume_percent, Some(45));
    assert_eq!(parsed.muted, Some(false));
    assert_eq!(parsed.sinks.len(), 2);
    assert_eq!(parsed.sources.len(), 2);
    assert!(!parsed.sinks.contains_key("99"));
    assert_eq!(parsed.sinks["52"].volume_percent, Some(80));
    assert_eq!(parsed.sinks["52"].muted, Some(true));
    assert_eq!(parsed.sources["53"].muted, Some(true));

    assert_eq!(parse_wpctl_get_volume("Volume: 0.45\n"), Some((45, false)));
    assert_eq!(
        parse_wpctl_get_volume("Volume: 0.80 [MUTED]\n"),
        Some((80, true))
    );
    assert_eq!(parse_wpctl_get_volume("Volume: 1.35\n"), Some((100, false)));
    assert_eq!(parse_wpctl_get_volume("Volume: -0.10\n"), None);
    assert_eq!(parse_wpctl_get_volume("garbage"), None);
}

#[test]
fn nm_settings_identity_extractor_ignores_all_secret_sections() {
    let fake_settings = [
        (
            "connection",
            vec![
                ("id", "Corp-WiFi"),
                ("uuid", "11111111-2222-3333-4444-555555555555"),
                ("type", "802-11-wireless"),
            ],
        ),
        (
            "802-11-wireless-security",
            vec![("key-mgmt", "wpa-psk"), ("psk", "NEVER_TOUCH_THIS_PSK")],
        ),
        ("vpn", vec![("secrets", "NEVER_TOUCH_VPN_KEY")]),
        ("802-1x", vec![("password", "NEVER_TOUCH_8021X_PASS")]),
    ];
    let ident = extract_nm_profile_identity_from_strings(fake_settings);
    assert_eq!(ident.id.as_deref(), Some("Corp-WiFi"));
    assert_eq!(
        ident.uuid.as_deref(),
        Some("11111111-2222-3333-4444-555555555555")
    );
    assert!(ident.matches("Corp-WiFi"));
    assert!(ident.matches("11111111-2222-3333-4444-555555555555"));
    assert!(!ident.matches("NEVER_TOUCH_THIS_PSK"));
    assert!(!ident.matches("NEVER_TOUCH_VPN_KEY"));
    assert!(!ident.matches("NEVER_TOUCH_8021X_PASS"));

    for (code, expected) in [
        (0, NetConnectivity::Unknown),
        (1, NetConnectivity::None),
        (2, NetConnectivity::Portal),
        (3, NetConnectivity::Limited),
        (4, NetConnectivity::Full),
    ] {
        assert_eq!(map_nm_connectivity(code), expected);
    }
    assert_eq!(parse_nm_ssid_bytes(b"HomeNet"), Some("HomeNet".into()));
    assert_eq!(parse_nm_ssid_bytes(b""), None);
    assert_eq!(parse_nm_ssid_bytes(b"bad\x00ssid"), None);
}

#[test]
fn upower_snapshot_maps_laptop_battery_low_battery_and_ac_only_desktop() {
    let laptop = parse_upower_snapshot(true, 2, true, 83.6, 2, 7200, 1);
    assert!(!laptop.on_ac);
    assert_eq!(laptop.battery_percent, Some(84));
    assert_eq!(laptop.state, PowerBatteryState::Discharging);
    assert_eq!(laptop.time_to_empty_secs, Some(7200));
    assert!(!laptop.low_battery);

    let low = parse_upower_snapshot(true, 2, true, 12.0, 2, 900, 3);
    assert!(low.low_battery);
    assert_eq!(low.battery_percent, Some(12));

    let desktop_ac = parse_upower_snapshot(false, 1, false, 0.0, 0, 0, 0);
    assert!(desktop_ac.on_ac);
    assert_eq!(desktop_ac.battery_percent, None);
    assert_eq!(desktop_ac.state, PowerBatteryState::AcOnly);
    assert!(!desktop_ac.low_battery);

    assert_eq!(map_upower_device_state(1), PowerBatteryState::Charging);
    assert_eq!(map_upower_device_state(4), PowerBatteryState::FullyCharged);
    assert_eq!(map_upower_device_state(99), PowerBatteryState::Unknown);
}

#[cfg(not(target_os = "linux"))]
#[tokio::test]
async fn non_linux_host_backend_fails_closed_with_unsupported() {
    use super::host_linux::{LinuxHostBackend, LinuxHostConfig};

    let backend = Arc::new(LinuxHostBackend::new(LinuxHostConfig::default()));
    assert_eq!(backend.refresh_all().await, Err(ErrorCode::Unsupported));
    assert_eq!(
        backend.audio_ctl(AudioControlCommand::Mute).await,
        Err(ErrorCode::Unsupported)
    );
    assert_eq!(
        backend
            .net_ctl(NetControlCommand::Wifi { enabled: false })
            .await,
        Err(ErrorCode::Unsupported)
    );
    assert_eq!(
        backend
            .power_ctl(PowerControlCommand::SetProfile(PowerProfile::Balanced))
            .await,
        Err(ErrorCode::Unsupported)
    );

    let (a, n, p) = (
        backend.audio_status().await,
        backend.net_status().await,
        backend.power_status().await,
    );
    assert!(
        !a.unwrap_or_else(|e| panic!("audio: {e:?}"))
            .backend_connected
    );
    assert!(!n.unwrap_or_else(|e| panic!("net: {e:?}")).backend_connected);
    assert!(
        !p.unwrap_or_else(|e| panic!("power: {e:?}"))
            .backend_connected
    );

    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let handle = backend.spawn_event_observer(stop_rx, Duration::from_millis(50));
    let _ = stop_tx.send(true);
    handle
        .await
        .unwrap_or_else(|e| panic!("observer join: {e}"));
}

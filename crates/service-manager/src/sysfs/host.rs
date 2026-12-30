//! Three system-host `/mnt/sys/*` trees (`audio`, `net`, `power`) backed by a pluggable
//! [`SysHostBackend`] trait (`alan-sys-host` fault domain, ADR-0076).
//!
//! Security boundaries enforced directly at the `aP` [`FileServer`] layer:
//! - `:ro` mounts fail at `open` with [`ErrorCode::NoAccess`] (via [`SysDomainFs`]).
//! - `/mnt/sys/net` never reads, requests, or projects Wi-Fi PSKs, VPN private keys, or
//!   802.1X credentials; only saved profiles may be activated by name or UUID.
//! - `/mnt/sys/power` requires `policy.privileged_shell` for `lock` and `suspend`
//!   ([`ErrorCode::NoAccess`] otherwise), bounds active inhibitor count to
//!   [`MAX_POWER_INHIBITORS`], and sanitizes/bounds inhibitor reason strings.

use std::sync::Arc;

use alan_ap::{ErrorCode, FileServer, Stream};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use super::server::{SysDomainFs, SysDomainTree, SysNodeSpec};
use super::{SysDomain, SysEventLog, SysMountPolicy, valid_sys_entry_id};
use crate::fileserver_util::{encode_pretty_json, join_lines, parse_single_line_ctl};

/// Maximum concurrent power inhibitors accepted on `/mnt/sys/power/ctl`.
pub const MAX_POWER_INHIBITORS: usize = 64;

/// Maximum UTF-8 byte length of a sanitized inhibitor reason string.
pub const MAX_INHIBITOR_REASON_BYTES: usize = 128;

/// Maximum UTF-8 byte length of a saved NetworkManager profile identifier.
pub const MAX_NET_PROFILE_NAME_BYTES: usize = 128;

/// Metadata for one audio sink or source projected at `/mnt/sys/audio/{sinks,sources}/<id>.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AudioEndpointMeta {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume_percent: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub muted: Option<bool>,
}

/// Status snapshot projected at `/mnt/sys/audio/status`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AudioStatus {
    pub backend_connected: bool,
    pub default_sink: Option<String>,
    pub default_source: Option<String>,
    pub volume_percent: Option<u8>,
    pub muted: Option<bool>,
    pub generation: u64,
    pub updated_at: String,
}

/// Network connectivity posture mapped from NetworkManager `NMConnectivityState`.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NetConnectivity {
    #[default]
    Unknown,
    None,
    Portal,
    Limited,
    Full,
}

impl NetConnectivity {
    /// Canonical lowercase representation used in JSON status and NDJSON events.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::None => "none",
            Self::Portal => "portal",
            Self::Limited => "limited",
            Self::Full => "full",
        }
    }
}

/// Status snapshot projected at `/mnt/sys/net/status`.
///
/// SECURITY: Never carries Wi-Fi PSKs, VPN private keys, or 802.1X credentials.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NetStatus {
    pub backend_connected: bool,
    pub connectivity: NetConnectivity,
    pub active_interfaces: Vec<String>,
    pub wifi_enabled: bool,
    pub active_ssid: Option<String>,
    pub vpn_active: bool,
    pub generation: u64,
    pub updated_at: String,
}

/// Battery or AC supply posture projected at `/mnt/sys/power/status`.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PowerBatteryState {
    #[default]
    Unknown,
    AcOnly,
    Charging,
    Discharging,
    Empty,
    FullyCharged,
    PendingCharge,
    PendingDischarge,
}

impl PowerBatteryState {
    /// Canonical snake_case label for events and status snapshots.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::AcOnly => "ac_only",
            Self::Charging => "charging",
            Self::Discharging => "discharging",
            Self::Empty => "empty",
            Self::FullyCharged => "fully_charged",
            Self::PendingCharge => "pending_charge",
            Self::PendingDischarge => "pending_discharge",
        }
    }
}

/// Active system power profile (`org.freedesktop.UPower.PowerProfiles`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PowerProfile {
    PowerSaver,
    Balanced,
    Performance,
}

impl PowerProfile {
    /// Canonical kebab-case D-Bus and `ctl` identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PowerSaver => "power-saver",
            Self::Balanced => "balanced",
            Self::Performance => "performance",
        }
    }

    /// Parse a canonical kebab-case power profile name.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "power-saver" => Some(Self::PowerSaver),
            "balanced" => Some(Self::Balanced),
            "performance" => Some(Self::Performance),
            _ => None,
        }
    }
}

/// One active sleep/idle inhibitor lease tracked by `/mnt/sys/power`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PowerInhibitor {
    pub id: String,
    pub reason: String,
    pub acquired_at: String,
}

/// Status snapshot projected at `/mnt/sys/power/status`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PowerStatus {
    pub backend_connected: bool,
    pub on_ac: bool,
    pub battery_percent: Option<u8>,
    pub state: PowerBatteryState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time_to_empty_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power_profile: Option<PowerProfile>,
    pub inhibitors: Vec<PowerInhibitor>,
    pub generation: u64,
    pub updated_at: String,
}

/// Control commands for `/mnt/sys/audio/ctl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioControlCommand {
    SetVolume { percent: u8 },
    Mute,
    Unmute,
    ToggleMute,
    SetDefaultSink { id: String },
    SetDefaultSource { id: String },
}

/// Control commands for `/mnt/sys/net/ctl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetControlCommand {
    Wifi { enabled: bool },
    Connect { saved_profile: String },
    Disconnect { iface: String },
}

/// Control commands for `/mnt/sys/power/ctl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PowerControlCommand {
    SetProfile(PowerProfile),
    Inhibit { reason: String },
    Uninhibit { id: String },
    Lock,
    Suspend,
}

/// Pluggable system-host backend behind `/mnt/sys/{audio,net,power}`.
///
/// Implemented by [`super::LinuxHostBackend`] on Linux (`wpctl` + pure-Rust `zbus 6` for
/// NetworkManager, UPower, PowerProfiles, and `systemd-logind`) and mockable for offline tests.
#[async_trait]
pub trait SysHostBackend: Send + Sync {
    /// Return the append-only metadata [`SysEventLog`] for `domain`.
    fn events(&self, domain: SysDomain) -> SysEventLog;

    /// Read `/mnt/sys/audio/status`.
    async fn audio_status(&self) -> Result<AudioStatus, ErrorCode>;
    /// List PipeWire audio sink identifiers projected under `/mnt/sys/audio/sinks/<id>.json`.
    async fn list_sink_ids(&self) -> Result<Vec<String>, ErrorCode>;
    /// Read metadata for one audio sink.
    async fn audio_sink(&self, id: &str) -> Result<AudioEndpointMeta, ErrorCode>;
    /// List PipeWire audio source identifiers projected under `/mnt/sys/audio/sources/<id>.json`.
    async fn list_source_ids(&self) -> Result<Vec<String>, ErrorCode>;
    /// Read metadata for one audio source.
    async fn audio_source(&self, id: &str) -> Result<AudioEndpointMeta, ErrorCode>;
    /// Execute one validated `/mnt/sys/audio/ctl` command.
    async fn audio_ctl(&self, command: AudioControlCommand) -> Result<(), ErrorCode>;

    /// Read `/mnt/sys/net/status` (metadata only; never includes credentials).
    async fn net_status(&self) -> Result<NetStatus, ErrorCode>;
    /// Execute one validated `/mnt/sys/net/ctl` command.
    async fn net_ctl(&self, command: NetControlCommand) -> Result<(), ErrorCode>;

    /// Read `/mnt/sys/power/status`.
    async fn power_status(&self) -> Result<PowerStatus, ErrorCode>;
    /// Execute one validated `/mnt/sys/power/ctl` command.
    async fn power_ctl(&self, command: PowerControlCommand) -> Result<(), ErrorCode>;
}

/// Bundled set of the 3 system-host `aP` [`FileServer`] instances sharing one backend.
pub struct HostDomainServers {
    pub audio: Arc<dyn FileServer>,
    pub net: Arc<dyn FileServer>,
    pub power: Arc<dyn FileServer>,
}

impl HostDomainServers {
    /// Build all three host-domain `aP` file servers bound to `backend` under `policy`.
    pub fn build<B: SysHostBackend + 'static>(backend: Arc<B>, policy: SysMountPolicy) -> Self {
        Self {
            audio: Arc::new(SysDomainFs::new(
                Arc::new(SysAudioDomain::new(Arc::clone(&backend))),
                policy,
            )),
            net: Arc::new(SysDomainFs::new(
                Arc::new(SysNetDomain::new(Arc::clone(&backend))),
                policy,
            )),
            power: Arc::new(SysDomainFs::new(
                Arc::new(SysPowerDomain::new(backend)),
                policy,
            )),
        }
    }

    /// Construct a fresh per-connection [`FileServer`] for one host domain.
    pub fn server_for_domain<B: SysHostBackend + 'static>(
        domain: SysDomain,
        backend: Arc<B>,
        policy: SysMountPolicy,
    ) -> Option<Arc<dyn FileServer>> {
        match domain {
            SysDomain::Audio => Some(Arc::new(SysDomainFs::new(
                Arc::new(SysAudioDomain::new(backend)),
                policy,
            ))),
            SysDomain::Net => Some(Arc::new(SysDomainFs::new(
                Arc::new(SysNetDomain::new(backend)),
                policy,
            ))),
            SysDomain::Power => Some(Arc::new(SysDomainFs::new(
                Arc::new(SysPowerDomain::new(backend)),
                policy,
            ))),
            SysDomain::Win
            | SysDomain::Security
            | SysDomain::Input
            | SysDomain::Clipboard
            | SysDomain::Display => None,
        }
    }

    /// Look up the prebuilt [`FileServer`] for one host domain.
    pub fn for_domain(&self, domain: SysDomain) -> Option<Arc<dyn FileServer>> {
        match domain {
            SysDomain::Audio => Some(Arc::clone(&self.audio)),
            SysDomain::Net => Some(Arc::clone(&self.net)),
            SysDomain::Power => Some(Arc::clone(&self.power)),
            SysDomain::Win
            | SysDomain::Security
            | SysDomain::Input
            | SysDomain::Clipboard
            | SysDomain::Display => None,
        }
    }
}

/// Sanitize and validate an inhibitor reason string for `/mnt/sys/power/ctl`.
///
/// Rejects empty strings, control characters, and values exceeding [`MAX_INHIBITOR_REASON_BYTES`],
/// collapsing internal ASCII/Unicode whitespace runs into single spaces.
pub fn sanitize_inhibitor_reason(raw: &str) -> Result<String, ErrorCode> {
    if raw.chars().any(char::is_control) {
        return Err(ErrorCode::BadRequest);
    }
    let normalized = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() || normalized.len() > MAX_INHIBITOR_REASON_BYTES {
        return Err(ErrorCode::BadRequest);
    }
    Ok(normalized)
}

/// Validate a saved NetworkManager profile name or UUID passed to `/mnt/sys/net/ctl`.
pub fn validate_net_profile_name(raw: &str) -> Result<String, ErrorCode> {
    if raw.chars().any(char::is_control) {
        return Err(ErrorCode::BadRequest);
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_NET_PROFILE_NAME_BYTES {
        return Err(ErrorCode::BadRequest);
    }
    Ok(trimmed.to_string())
}

// ---------------------------------------------------------------------------
// 1. /mnt/sys/audio
// ---------------------------------------------------------------------------

/// Virtual node identifiers inside `/mnt/sys/audio`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AudioNode {
    Root,
    Status,
    Events,
    Volume,
    Muted,
    SinksDir,
    SinkFile(String),
    SourcesDir,
    SourceFile(String),
    Ctl,
}

/// `/mnt/sys/audio` [`SysDomainTree`] projecting PipeWire sinks, sources, volume, and mute state.
pub struct SysAudioDomain<B: SysHostBackend> {
    backend: Arc<B>,
}

impl<B: SysHostBackend> SysAudioDomain<B> {
    /// Create a `/mnt/sys/audio` tree backed by `backend`.
    pub fn new(backend: Arc<B>) -> Self {
        Self { backend }
    }
}

#[async_trait]
impl<B: SysHostBackend + 'static> SysDomainTree for SysAudioDomain<B> {
    type Node = AudioNode;

    fn root(&self) -> Self::Node {
        AudioNode::Root
    }

    fn node_name(&self, node: &Self::Node) -> String {
        match node {
            AudioNode::Root => "audio".into(),
            AudioNode::Status => "status".into(),
            AudioNode::Events => "events".into(),
            AudioNode::Volume => "volume".into(),
            AudioNode::Muted => "muted".into(),
            AudioNode::SinksDir => "sinks".into(),
            AudioNode::SinkFile(id) => format!("{id}.json"),
            AudioNode::SourcesDir => "sources".into(),
            AudioNode::SourceFile(id) => format!("{id}.json"),
            AudioNode::Ctl => "ctl".into(),
        }
    }

    fn node_spec(&self, node: &Self::Node) -> SysNodeSpec {
        match node {
            AudioNode::Root | AudioNode::SinksDir | AudioNode::SourcesDir => SysNodeSpec::dir(),
            AudioNode::Status
            | AudioNode::Volume
            | AudioNode::Muted
            | AudioNode::SinkFile(_)
            | AudioNode::SourceFile(_) => SysNodeSpec::read_only_file(),
            AudioNode::Events => SysNodeSpec::event_stream(),
            AudioNode::Ctl => SysNodeSpec::write_only_ctl(),
        }
    }

    async fn resolve_child(
        &self,
        parent: &Self::Node,
        name: &str,
    ) -> Result<Self::Node, ErrorCode> {
        match parent {
            AudioNode::Root => match name {
                "status" => Ok(AudioNode::Status),
                "events" => Ok(AudioNode::Events),
                "volume" => Ok(AudioNode::Volume),
                "muted" => Ok(AudioNode::Muted),
                "sinks" => Ok(AudioNode::SinksDir),
                "sources" => Ok(AudioNode::SourcesDir),
                "ctl" => Ok(AudioNode::Ctl),
                _ => Err(ErrorCode::NotFound),
            },
            AudioNode::SinksDir => {
                let id = name.strip_suffix(".json").ok_or(ErrorCode::NotFound)?;
                if !valid_sys_entry_id(id) {
                    return Err(ErrorCode::NotFound);
                }
                let ids = self.backend.list_sink_ids().await?;
                if ids.iter().any(|existing| existing == id) {
                    Ok(AudioNode::SinkFile(id.to_string()))
                } else {
                    Err(ErrorCode::NotFound)
                }
            }
            AudioNode::SourcesDir => {
                let id = name.strip_suffix(".json").ok_or(ErrorCode::NotFound)?;
                if !valid_sys_entry_id(id) {
                    return Err(ErrorCode::NotFound);
                }
                let ids = self.backend.list_source_ids().await?;
                if ids.iter().any(|existing| existing == id) {
                    Ok(AudioNode::SourceFile(id.to_string()))
                } else {
                    Err(ErrorCode::NotFound)
                }
            }
            _ => Err(ErrorCode::NotDirectory),
        }
    }

    async fn read_node(
        &self,
        node: &Self::Node,
        _policy: SysMountPolicy,
    ) -> Result<Vec<u8>, ErrorCode> {
        match node {
            AudioNode::Root => Ok(join_lines([
                "ctl".into(),
                "events".into(),
                "muted".into(),
                "sinks".into(),
                "sources".into(),
                "status".into(),
                "volume".into(),
            ])),
            AudioNode::Status => encode_pretty_json(&self.backend.audio_status().await?),
            AudioNode::Volume => {
                let st = self.backend.audio_status().await?;
                match st.volume_percent {
                    Some(v) => Ok(format!("{v}\n").into_bytes()),
                    None if !st.backend_connected => Err(ErrorCode::Io),
                    None => Err(ErrorCode::Unsupported),
                }
            }
            AudioNode::Muted => {
                let st = self.backend.audio_status().await?;
                match st.muted {
                    Some(m) => Ok(format!("{m}\n").into_bytes()),
                    None if !st.backend_connected => Err(ErrorCode::Io),
                    None => Err(ErrorCode::Unsupported),
                }
            }
            AudioNode::SinksDir => {
                let mut entries: Vec<String> = self
                    .backend
                    .list_sink_ids()
                    .await?
                    .into_iter()
                    .map(|id| format!("{id}.json"))
                    .collect();
                entries.sort();
                Ok(join_lines(entries))
            }
            AudioNode::SinkFile(id) => encode_pretty_json(&self.backend.audio_sink(id).await?),
            AudioNode::SourcesDir => {
                let mut entries: Vec<String> = self
                    .backend
                    .list_source_ids()
                    .await?
                    .into_iter()
                    .map(|id| format!("{id}.json"))
                    .collect();
                entries.sort();
                Ok(join_lines(entries))
            }
            AudioNode::SourceFile(id) => encode_pretty_json(&self.backend.audio_source(id).await?),
            AudioNode::Events | AudioNode::Ctl => Err(ErrorCode::NoAccess),
        }
    }

    async fn commit_ctl(
        &self,
        node: &Self::Node,
        bytes: &[u8],
        _policy: SysMountPolicy,
    ) -> Result<(), ErrorCode> {
        if *node != AudioNode::Ctl {
            return Err(ErrorCode::NoAccess);
        }
        let line = parse_single_line_ctl(bytes)?;
        let cmd = parse_audio_ctl(&line)?;
        self.backend.audio_ctl(cmd).await
    }

    fn event_stream(&self) -> Stream {
        self.backend.events(SysDomain::Audio).stream()
    }
}

fn parse_audio_ctl(line: &str) -> Result<AudioControlCommand, ErrorCode> {
    let parts: Vec<&str> = line.split_whitespace().collect();
    match parts.as_slice() {
        ["set-volume", raw] => {
            let percent = raw.parse::<u8>().map_err(|_| ErrorCode::BadRequest)?;
            if percent > 100 {
                return Err(ErrorCode::BadRequest);
            }
            Ok(AudioControlCommand::SetVolume { percent })
        }
        ["mute"] => Ok(AudioControlCommand::Mute),
        ["unmute"] => Ok(AudioControlCommand::Unmute),
        ["toggle-mute"] => Ok(AudioControlCommand::ToggleMute),
        ["set-default-sink", id] if valid_sys_entry_id(id) => {
            Ok(AudioControlCommand::SetDefaultSink {
                id: (*id).to_string(),
            })
        }
        ["set-default-source", id] if valid_sys_entry_id(id) => {
            Ok(AudioControlCommand::SetDefaultSource {
                id: (*id).to_string(),
            })
        }
        _ => Err(ErrorCode::BadRequest),
    }
}

// ---------------------------------------------------------------------------
// 2. /mnt/sys/net
// ---------------------------------------------------------------------------

/// Virtual node identifiers inside `/mnt/sys/net`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NetNode {
    Root,
    Status,
    Events,
    Ctl,
}

/// `/mnt/sys/net` [`SysDomainTree`] projecting NetworkManager connectivity and safe controls.
///
/// SECURITY: Never exposes Wi-Fi PSKs, VPN private keys, or 802.1X credentials.
pub struct SysNetDomain<B: SysHostBackend> {
    backend: Arc<B>,
}

impl<B: SysHostBackend> SysNetDomain<B> {
    /// Create a `/mnt/sys/net` tree backed by `backend`.
    pub fn new(backend: Arc<B>) -> Self {
        Self { backend }
    }
}

#[async_trait]
impl<B: SysHostBackend + 'static> SysDomainTree for SysNetDomain<B> {
    type Node = NetNode;

    fn root(&self) -> Self::Node {
        NetNode::Root
    }

    fn node_name(&self, node: &Self::Node) -> String {
        match node {
            NetNode::Root => "net".into(),
            NetNode::Status => "status".into(),
            NetNode::Events => "events".into(),
            NetNode::Ctl => "ctl".into(),
        }
    }

    fn node_spec(&self, node: &Self::Node) -> SysNodeSpec {
        match node {
            NetNode::Root => SysNodeSpec::dir(),
            NetNode::Status => SysNodeSpec::read_only_file(),
            NetNode::Events => SysNodeSpec::event_stream(),
            NetNode::Ctl => SysNodeSpec::write_only_ctl(),
        }
    }

    async fn resolve_child(
        &self,
        parent: &Self::Node,
        name: &str,
    ) -> Result<Self::Node, ErrorCode> {
        if *parent != NetNode::Root {
            return Err(ErrorCode::NotDirectory);
        }
        match name {
            "status" => Ok(NetNode::Status),
            "events" => Ok(NetNode::Events),
            "ctl" => Ok(NetNode::Ctl),
            _ => Err(ErrorCode::NotFound),
        }
    }

    async fn read_node(
        &self,
        node: &Self::Node,
        _policy: SysMountPolicy,
    ) -> Result<Vec<u8>, ErrorCode> {
        match node {
            NetNode::Root => Ok(join_lines(["ctl".into(), "events".into(), "status".into()])),
            NetNode::Status => encode_pretty_json(&self.backend.net_status().await?),
            NetNode::Events | NetNode::Ctl => Err(ErrorCode::NoAccess),
        }
    }

    async fn commit_ctl(
        &self,
        node: &Self::Node,
        bytes: &[u8],
        _policy: SysMountPolicy,
    ) -> Result<(), ErrorCode> {
        if *node != NetNode::Ctl {
            return Err(ErrorCode::NoAccess);
        }
        let line = parse_single_line_ctl(bytes)?;
        let cmd = parse_net_ctl(&line)?;
        self.backend.net_ctl(cmd).await
    }

    fn event_stream(&self) -> Stream {
        self.backend.events(SysDomain::Net).stream()
    }
}

fn parse_net_ctl(line: &str) -> Result<NetControlCommand, ErrorCode> {
    if let Some(rest) = line.strip_prefix("connect ") {
        let saved_profile = validate_net_profile_name(rest)?;
        return Ok(NetControlCommand::Connect { saved_profile });
    }
    let parts: Vec<&str> = line.split_whitespace().collect();
    match parts.as_slice() {
        ["wifi", "on"] => Ok(NetControlCommand::Wifi { enabled: true }),
        ["wifi", "off"] => Ok(NetControlCommand::Wifi { enabled: false }),
        ["disconnect", iface] if valid_sys_entry_id(iface) => Ok(NetControlCommand::Disconnect {
            iface: (*iface).to_string(),
        }),
        _ => Err(ErrorCode::BadRequest),
    }
}

// ---------------------------------------------------------------------------
// 3. /mnt/sys/power
// ---------------------------------------------------------------------------

/// Virtual node identifiers inside `/mnt/sys/power`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PowerNode {
    Root,
    Status,
    Battery,
    Events,
    Ctl,
}

/// `/mnt/sys/power` [`SysDomainTree`] projecting UPower, PowerProfiles, and `logind` controls.
pub struct SysPowerDomain<B: SysHostBackend> {
    backend: Arc<B>,
}

impl<B: SysHostBackend> SysPowerDomain<B> {
    /// Create a `/mnt/sys/power` tree backed by `backend`.
    pub fn new(backend: Arc<B>) -> Self {
        Self { backend }
    }
}

#[async_trait]
impl<B: SysHostBackend + 'static> SysDomainTree for SysPowerDomain<B> {
    type Node = PowerNode;

    fn root(&self) -> Self::Node {
        PowerNode::Root
    }

    fn node_name(&self, node: &Self::Node) -> String {
        match node {
            PowerNode::Root => "power".into(),
            PowerNode::Status => "status".into(),
            PowerNode::Battery => "battery".into(),
            PowerNode::Events => "events".into(),
            PowerNode::Ctl => "ctl".into(),
        }
    }

    fn node_spec(&self, node: &Self::Node) -> SysNodeSpec {
        match node {
            PowerNode::Root => SysNodeSpec::dir(),
            PowerNode::Status | PowerNode::Battery => SysNodeSpec::read_only_file(),
            PowerNode::Events => SysNodeSpec::event_stream(),
            PowerNode::Ctl => SysNodeSpec::write_only_ctl(),
        }
    }

    async fn resolve_child(
        &self,
        parent: &Self::Node,
        name: &str,
    ) -> Result<Self::Node, ErrorCode> {
        if *parent != PowerNode::Root {
            return Err(ErrorCode::NotDirectory);
        }
        match name {
            "status" => Ok(PowerNode::Status),
            "battery" => Ok(PowerNode::Battery),
            "events" => Ok(PowerNode::Events),
            "ctl" => Ok(PowerNode::Ctl),
            _ => Err(ErrorCode::NotFound),
        }
    }

    async fn read_node(
        &self,
        node: &Self::Node,
        _policy: SysMountPolicy,
    ) -> Result<Vec<u8>, ErrorCode> {
        match node {
            PowerNode::Root => Ok(join_lines([
                "battery".into(),
                "ctl".into(),
                "events".into(),
                "status".into(),
            ])),
            PowerNode::Status => encode_pretty_json(&self.backend.power_status().await?),
            PowerNode::Battery => {
                let st = self.backend.power_status().await?;
                if let Some(pct) = st.battery_percent {
                    Ok(format!("{pct}\n").into_bytes())
                } else if st.on_ac {
                    Ok(b"ac\n".to_vec())
                } else if !st.backend_connected {
                    Err(ErrorCode::Io)
                } else {
                    Err(ErrorCode::Unsupported)
                }
            }
            PowerNode::Events | PowerNode::Ctl => Err(ErrorCode::NoAccess),
        }
    }

    async fn commit_ctl(
        &self,
        node: &Self::Node,
        bytes: &[u8],
        policy: SysMountPolicy,
    ) -> Result<(), ErrorCode> {
        if *node != PowerNode::Ctl {
            return Err(ErrorCode::NoAccess);
        }
        let line = parse_single_line_ctl(bytes)?;
        let cmd = parse_power_ctl(&line)?;
        if matches!(
            cmd,
            PowerControlCommand::Lock | PowerControlCommand::Suspend
        ) && !policy.privileged_shell
        {
            return Err(ErrorCode::NoAccess);
        }
        if matches!(cmd, PowerControlCommand::Inhibit { .. })
            && self.backend.power_status().await?.inhibitors.len() >= MAX_POWER_INHIBITORS
        {
            return Err(ErrorCode::RateLimited);
        }
        self.backend.power_ctl(cmd).await
    }

    fn event_stream(&self) -> Stream {
        self.backend.events(SysDomain::Power).stream()
    }
}

fn parse_power_ctl(line: &str) -> Result<PowerControlCommand, ErrorCode> {
    if let Some(rest) = line.strip_prefix("inhibit ") {
        let reason = sanitize_inhibitor_reason(rest)?;
        return Ok(PowerControlCommand::Inhibit { reason });
    }
    let parts: Vec<&str> = line.split_whitespace().collect();
    match parts.as_slice() {
        ["profile", raw] => {
            let profile = PowerProfile::parse(raw).ok_or(ErrorCode::BadRequest)?;
            Ok(PowerControlCommand::SetProfile(profile))
        }
        ["uninhibit", id] if valid_sys_entry_id(id) => Ok(PowerControlCommand::Uninhibit {
            id: (*id).to_string(),
        }),
        ["lock"] => Ok(PowerControlCommand::Lock),
        ["suspend"] => Ok(PowerControlCommand::Suspend),
        _ => Err(ErrorCode::BadRequest),
    }
}

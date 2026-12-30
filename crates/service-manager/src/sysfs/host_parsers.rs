//! Cross-platform pure parsers and protocol mappers for `alan-sys-host`.
//!
//! Kept free of OS-specific dependencies so PipeWire (`wpctl`), NetworkManager, UPower,
//! and PowerProfiles parsing logic is exercised identically on macOS and Linux.

use std::collections::BTreeMap;

#[cfg(any(target_os = "linux", test))]
use super::host::PowerProfile;
use super::host::{AudioEndpointMeta, NetConnectivity, PowerBatteryState};

/// Snapshot produced by NetworkManager queries (or unit tests) and applied by `LinuxHostBackend`.
#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HostNetSnapshot {
    pub connectivity: NetConnectivity,
    pub active_interfaces: Vec<String>,
    pub wifi_enabled: bool,
    pub active_ssid: Option<String>,
    pub vpn_active: bool,
    pub last_wifi_scan: Option<i64>,
}

/// Snapshot produced by UPower + PowerProfiles queries (or unit tests) and applied by
/// `LinuxHostBackend`.
#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct HostPowerSnapshot {
    pub upower: ParsedUpowerSnapshot,
    pub power_profile: Option<PowerProfile>,
}

/// Battery percentage threshold at or below which `/mnt/sys/power/events` emits `low_battery`
/// when running off AC power.
pub const LOW_BATTERY_THRESHOLD_PERCENT: u8 = 15;

/// Parsed snapshot of `wpctl status` audio sinks and sources.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedWpctlAudio {
    pub sinks: BTreeMap<String, AudioEndpointMeta>,
    pub sources: BTreeMap<String, AudioEndpointMeta>,
    pub default_sink: Option<String>,
    pub default_source: Option<String>,
    pub volume_percent: Option<u8>,
    pub muted: Option<bool>,
}

/// Parse `wpctl status` stdout into structured audio sinks, sources, default endpoints,
/// and default sink volume/mute state.
pub fn parse_wpctl_status(output: &str) -> ParsedWpctlAudio {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum TopSection {
        None,
        Audio,
        Other,
    }
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum AudioSubSection {
        None,
        Sinks,
        Sources,
        Other,
    }

    let mut parsed = ParsedWpctlAudio::default();
    let mut top = TopSection::None;
    let mut sub = AudioSubSection::None;

    for raw_line in output.lines() {
        let trimmed_end = raw_line.trim_end();
        if trimmed_end.is_empty() {
            continue;
        }
        // Top-level sections start at column 0 without box-drawing indentation.
        if !raw_line.starts_with(char::is_whitespace) && !raw_line.starts_with(['│', '├', '└', '─'])
        {
            let heading = trimmed_end.trim();
            top = if heading == "Audio" {
                TopSection::Audio
            } else if heading == "Video" || heading == "Settings" {
                TopSection::Other
            } else {
                top
            };
            sub = AudioSubSection::None;
            continue;
        }

        if top != TopSection::Audio {
            continue;
        }

        let cleaned = strip_tree_prefix(trimmed_end);
        if cleaned.is_empty() {
            continue;
        }
        if cleaned.ends_with(':') {
            sub = match cleaned {
                "Sinks:" => AudioSubSection::Sinks,
                "Sources:" => AudioSubSection::Sources,
                _ => AudioSubSection::Other,
            };
            continue;
        }

        if !matches!(sub, AudioSubSection::Sinks | AudioSubSection::Sources) {
            continue;
        }
        let Some(meta) = parse_wpctl_endpoint_line(cleaned) else {
            continue;
        };
        match sub {
            AudioSubSection::Sinks => {
                if meta.is_default {
                    parsed.default_sink = Some(meta.id.clone());
                    parsed.volume_percent = meta.volume_percent;
                    parsed.muted = meta.muted;
                }
                parsed.sinks.insert(meta.id.clone(), meta);
            }
            AudioSubSection::Sources => {
                if meta.is_default {
                    parsed.default_source = Some(meta.id.clone());
                }
                parsed.sources.insert(meta.id.clone(), meta);
            }
            AudioSubSection::None | AudioSubSection::Other => {}
        }
    }

    parsed
}

fn strip_tree_prefix(line: &str) -> &str {
    line.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '│' | '├' | '└' | '─'))
}

fn parse_wpctl_endpoint_line(line: &str) -> Option<AudioEndpointMeta> {
    let (is_default, rest) = if let Some(after_star) = line.strip_prefix('*') {
        (true, after_star.trim_start())
    } else {
        (false, line)
    };
    let (raw_id, after_dot) = rest.split_once('.')?;
    let id = raw_id.trim();
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }

    let body = after_dot.trim();
    let (name_part, volume_percent, muted) = if let Some(vol_idx) = body.rfind("[vol:") {
        let name = body[..vol_idx].trim();
        let bracket = &body[vol_idx..];
        let (vol, is_muted) = parse_wpctl_bracket_vol(bracket);
        (name, vol, is_muted)
    } else {
        (body, None, None)
    };

    if name_part.is_empty() {
        return None;
    }
    Some(AudioEndpointMeta {
        id: id.to_string(),
        name: name_part.to_string(),
        is_default,
        volume_percent,
        muted,
    })
}

fn parse_wpctl_bracket_vol(bracket: &str) -> (Option<u8>, Option<bool>) {
    let Some(inner) = bracket
        .strip_prefix("[vol:")
        .and_then(|s| s.strip_suffix(']'))
    else {
        return (None, None);
    };
    let mut parts = inner.split_whitespace();
    let Some(raw_vol) = parts.next() else {
        return (None, None);
    };
    let Ok(val) = raw_vol.parse::<f64>() else {
        return (None, None);
    };
    if !val.is_finite() || val < 0.0 {
        return (None, None);
    }
    let percent = (val * 100.0).round().clamp(0.0, 100.0) as u8;
    let muted = parts.any(|tok| tok.eq_ignore_ascii_case("muted"));
    (Some(percent), Some(muted))
}

/// Parse `wpctl get-volume @DEFAULT_AUDIO_SINK@` output (`"Volume: 0.45"` or `"Volume: 0.45 [MUTED]"`).
pub fn parse_wpctl_get_volume(output: &str) -> Option<(u8, bool)> {
    let line = output.lines().find(|l| !l.trim().is_empty())?.trim();
    let rest = line.strip_prefix("Volume:")?.trim();
    let mut parts = rest.split_whitespace();
    let raw_val = parts.next()?;
    let val = raw_val.parse::<f64>().ok()?;
    if !val.is_finite() || val < 0.0 {
        return None;
    }
    let percent = (val * 100.0).round().clamp(0.0, 100.0) as u8;
    let muted = parts.any(|tok| tok.to_ascii_uppercase().contains("MUTED"));
    Some((percent, muted))
}

/// Map NetworkManager `NMConnectivityState` (`u32`) to [`NetConnectivity`].
pub const fn map_nm_connectivity(code: u32) -> NetConnectivity {
    match code {
        1 => NetConnectivity::None,
        2 => NetConnectivity::Portal,
        3 => NetConnectivity::Limited,
        4 => NetConnectivity::Full,
        _ => NetConnectivity::Unknown,
    }
}

/// Sanitize raw Wi-Fi SSID bytes from NetworkManager `AccessPoint.Ssid`.
pub fn parse_nm_ssid_bytes(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return None;
    }
    let text = String::from_utf8_lossy(bytes);
    if text.chars().any(char::is_control) {
        return None;
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Safe identity extracted from a NetworkManager `Settings.Connection.GetSettings` map.
///
/// SECURITY: Reads ONLY `connection.id` and `connection.uuid`; ignores every secret-bearing
/// section (`802-11-wireless-security`, `vpn`, `802-1x`, etc.).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NmSavedProfileIdentity {
    pub id: Option<String>,
    pub uuid: Option<String>,
}

impl NmSavedProfileIdentity {
    /// Return whether `query` matches this saved profile's `id` or `uuid`.
    pub fn matches(&self, query: &str) -> bool {
        self.id.as_deref() == Some(query) || self.uuid.as_deref() == Some(query)
    }
}

/// Extract ONLY `connection.id` and `connection.uuid` from a generic key/value settings map.
///
/// All non-`connection` sections and all fields other than `id` / `uuid` are ignored.
pub fn extract_nm_profile_identity_from_strings<'a, I, S>(sections: I) -> NmSavedProfileIdentity
where
    I: IntoIterator<Item = (&'a str, S)>,
    S: IntoIterator<Item = (&'a str, &'a str)>,
{
    for (section_name, entries) in sections {
        if section_name != "connection" {
            continue;
        }
        let mut id = None;
        let mut uuid = None;
        for (key, val) in entries {
            match key {
                "id" if !val.is_empty() => id = Some(val.to_string()),
                "uuid" if !val.is_empty() => uuid = Some(val.to_string()),
                _ => {}
            }
        }
        return NmSavedProfileIdentity { id, uuid };
    }
    NmSavedProfileIdentity {
        id: None,
        uuid: None,
    }
}

/// Map UPower `org.freedesktop.UPower.Device.State` (`u32`) to [`PowerBatteryState`].
pub const fn map_upower_device_state(code: u32) -> PowerBatteryState {
    match code {
        1 => PowerBatteryState::Charging,
        2 => PowerBatteryState::Discharging,
        3 => PowerBatteryState::Empty,
        4 => PowerBatteryState::FullyCharged,
        5 => PowerBatteryState::PendingCharge,
        6 => PowerBatteryState::PendingDischarge,
        _ => PowerBatteryState::Unknown,
    }
}

/// Computed battery/AC snapshot from UPower properties.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedUpowerSnapshot {
    pub on_ac: bool,
    pub battery_percent: Option<u8>,
    pub state: PowerBatteryState,
    pub time_to_empty_secs: Option<u64>,
    pub low_battery: bool,
}

/// Convert raw UPower `OnBattery` and `DisplayDevice` properties into a normalized snapshot.
///
/// On desktops/VMs with no battery (`dev_type != 2` or `!is_present`), returns `battery_percent = None`
/// and `state = PowerBatteryState::AcOnly` when on AC so `/mnt/sys/power/battery` yields `"ac\n"`.
pub fn parse_upower_snapshot(
    on_battery: bool,
    dev_type: u32,
    is_present: bool,
    percentage: f64,
    state_code: u32,
    time_to_empty: i64,
    warning_level: u32,
) -> ParsedUpowerSnapshot {
    const UPOWER_DEVICE_TYPE_BATTERY: u32 = 2;
    const UPOWER_WARNING_LOW: u32 = 3;

    let on_ac = !on_battery;
    if is_present && dev_type == UPOWER_DEVICE_TYPE_BATTERY {
        let pct = if percentage.is_finite() {
            Some(percentage.round().clamp(0.0, 100.0) as u8)
        } else {
            None
        };
        let state = map_upower_device_state(state_code);
        let time_to_empty_secs = u64::try_from(time_to_empty).ok().filter(|&secs| secs > 0);
        let low_battery = !on_ac
            && (warning_level >= UPOWER_WARNING_LOW
                || pct.is_some_and(|p| p <= LOW_BATTERY_THRESHOLD_PERCENT));
        ParsedUpowerSnapshot {
            on_ac,
            battery_percent: pct,
            state,
            time_to_empty_secs,
            low_battery,
        }
    } else {
        ParsedUpowerSnapshot {
            on_ac,
            battery_percent: None,
            state: if on_ac {
                PowerBatteryState::AcOnly
            } else {
                PowerBatteryState::Unknown
            },
            time_to_empty_secs: None,
            low_battery: false,
        }
    }
}

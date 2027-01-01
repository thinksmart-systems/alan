//! AlanOS `/mnt/sys/*` file-native OS & compositor adapters (`ADR-0076`).
//!
//! Pure compositor-domain `aP` [`alan_ap::FileServer`] primitives live in [`alan_sysfs`] so
//! standalone `apps/alan-comp` links only `alan-ap` + `alan-sysfs`. This module re-exports the
//! `alan-sysfs` public API for source compatibility and houses the `niri` Step 2 IPC adapter
//! (`niri.rs`) and system-host `alan-sys-host` (`audio`, `net`, `power`) domain adapters.

pub mod host;
#[cfg(target_os = "linux")]
mod host_dbus;
pub mod host_linux;
mod host_parsers;
#[cfg(test)]
mod host_tests;
pub mod niri;
mod niri_ipc;
#[cfg(all(test, unix))]
mod niri_tests;

#[cfg(unix)]
pub use alan_sysfs::AlanSysCompositorService;
#[cfg(unix)]
pub use alan_sysfs::service;
pub use alan_sysfs::{
    ClipboardControlCommand, ClipboardNode, ClipboardStatus, CompositorDomainServers,
    DisplayControlCommand, DisplayNode, DisplayOutputMeta, DisplayStatus, InputControlCommand,
    InputNode, InputStatus, LockState, MAX_SYSFS_CTL_BYTES, OverlayRuntimeState, PrivacyShieldMode,
    SecureInputState, SecurityControlCommand, SecurityNode, SecurityStatus, SysClipboardDomain,
    SysCompositorBackend, SysDisplayDomain, SysDomain, SysDomainFs, SysDomainTree, SysEvent,
    SysEventLog, SysIdleSource, SysInputAction, SysInputDomain, SysMountPolicy, SysNodeSpec,
    SysSecurityDomain, SysWinDomain, WinControlCommand, WinNode, WinStatus, WindowMeta, WindowRect,
    compositor, display, server, valid_sys_entry_id,
};
pub use host::{
    AudioControlCommand, AudioEndpointMeta, AudioNode, AudioStatus, MAX_INHIBITOR_REASON_BYTES,
    MAX_NET_PROFILE_NAME_BYTES, MAX_POWER_INHIBITORS, NetConnectivity, NetControlCommand, NetNode,
    NetStatus, PowerBatteryState, PowerControlCommand, PowerInhibitor, PowerNode, PowerProfile,
    PowerStatus, SysAudioDomain, SysHostBackend, SysNetDomain, SysPowerDomain,
    sanitize_inhibitor_reason, validate_net_profile_name,
};
#[cfg(unix)]
pub use host_linux::AlanSysHostService;
pub use host_linux::{
    LOW_BATTERY_THRESHOLD_PERCENT, LinuxHostBackend, LinuxHostConfig, NmSavedProfileIdentity,
    ParsedUpowerSnapshot, ParsedWpctlAudio, extract_nm_profile_identity_from_strings,
    map_nm_connectivity, map_upower_device_state, parse_nm_ssid_bytes, parse_upower_snapshot,
    parse_wpctl_get_volume, parse_wpctl_status,
};
pub use niri::{NiriCompositorBackend, NiriCompositorConfig};

#[cfg(test)]
mod tests {
    use alan_ap::{ErrorCode, Fid, FileServer, OpenMode};

    pub(super) async fn ap_read_all(
        server: &dyn FileServer,
        parts: &[&str],
    ) -> Result<Vec<u8>, ErrorCode> {
        let fid = Fid::fresh();
        let names: Vec<String> = parts.iter().map(|s| (*s).to_string()).collect();
        server.walk(Fid::ROOT, fid, &names).await?;
        if let Err(err) = server.open(fid, OpenMode::Read).await {
            let _ = server.clunk(fid).await;
            return Err(err);
        }
        let mut out = Vec::new();
        let mut offset = 0u64;
        loop {
            match server.read(fid, offset, 8192).await {
                Ok(chunk) if chunk.is_empty() => break,
                Ok(chunk) => {
                    offset = offset.saturating_add(chunk.len() as u64);
                    out.extend_from_slice(&chunk);
                }
                Err(err) => {
                    let _ = server.clunk(fid).await;
                    return Err(err);
                }
            }
        }
        server.clunk(fid).await?;
        Ok(out)
    }

    pub(super) async fn ap_write_ctl(
        server: &dyn FileServer,
        parts: &[&str],
        payload: &str,
    ) -> Result<(), ErrorCode> {
        let fid = Fid::fresh();
        let names: Vec<String> = parts.iter().map(|s| (*s).to_string()).collect();
        server.walk(Fid::ROOT, fid, &names).await?;
        if let Err(err) = server.open(fid, OpenMode::Write).await {
            let _ = server.discard(fid).await;
            return Err(err);
        }
        if let Err(err) =
            alan_ap::write_chunks(0, payload.as_bytes(), 64 * 1024, |offset, chunk| {
                server.write(fid, offset, chunk)
            })
            .await
            .and_then(|count| {
                if count as usize == payload.len() {
                    Ok(())
                } else {
                    Err(ErrorCode::Io)
                }
            })
        {
            let _ = server.discard(fid).await;
            return Err(err);
        }
        server.clunk(fid).await
    }
}

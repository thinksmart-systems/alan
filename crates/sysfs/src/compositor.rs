//! Five compositor-domain `/mnt/sys/*` trees (`win`, `security`, `input`, `clipboard`, `display`)
//! backed by a pluggable [`SysCompositorBackend`] trait (`niri` Step 2 -> `alan-comp` Steps 3–4).

use std::sync::Arc;

use alan_ap::{ErrorCode, FileServer, Stream};
use async_trait::async_trait;
use serde::Deserialize;

use crate::display::SysDisplayDomain;
use crate::server::{SysDomainFs, SysDomainTree, SysNodeSpec};
use crate::util::{encode_pretty_json, join_lines, parse_single_line_ctl};
use crate::{
    ClipboardStatus, DisplayOutputMeta, DisplayStatus, InputStatus, LockState, OverlayRuntimeState,
    PrivacyShieldMode, SecurityStatus, SysDomain, SysEventLog, SysIdleSource, SysInputAction,
    SysMountPolicy, WinStatus, WindowMeta, valid_sys_entry_id,
};

/// Top-level or per-window control commands for `/mnt/sys/win`.
#[derive(Debug, Clone, PartialEq)]
pub enum WinControlCommand {
    Refresh,
    Focus {
        window_id: String,
    },
    Close {
        window_id: String,
    },
    Maximize {
        window_id: String,
    },
    MoveColumn {
        window_id: String,
        index: u32,
    },
    Resize {
        window_id: String,
        ratio: f32,
    },
    ScrollTo {
        window_id: String,
    },
    SetPrivacy {
        window_id: String,
        mode: PrivacyShieldMode,
    },
}

/// Control commands for `/mnt/sys/security/ctl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecurityControlCommand {
    OverlayShow(OverlayRuntimeState),
    OverlayHide,
    RevokeAll,
}

/// Control commands for `/mnt/sys/input/ctl`.
#[derive(Debug, Clone, PartialEq)]
pub enum InputControlCommand {
    SeatAcquire { lease_id: String },
    SeatRelease { lease_id: String },
    Act(SysInputAction),
    CancelAll,
}

/// Control commands for `/mnt/sys/clipboard/ctl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardControlCommand {
    Clear,
    SetText(String),
}

/// Control commands for `/mnt/sys/display`.
#[derive(Debug, Clone, PartialEq)]
pub enum DisplayControlCommand {
    Dpms { output: String, on: bool },
    SetScale { output: String, scale: f32 },
    SetMode { output: String, mode: String },
    SetBrightness { output: String, percent: u8 },
}

/// Pluggable compositor backend behind `/mnt/sys/{win,security,input,clipboard,display}`.
///
/// Implemented by `NiriCompositorBackend` in Step 2 and natively by Smithay `alan-comp`
/// in Steps 3–4 without changing a single `/mnt/sys/*` path or wire schema.
#[async_trait]
pub trait SysCompositorBackend: Send + Sync {
    fn events(&self, domain: SysDomain) -> SysEventLog;

    async fn win_status(&self) -> Result<WinStatus, ErrorCode>;
    async fn list_window_ids(&self) -> Result<Vec<String>, ErrorCode>;
    async fn window_meta(&self, window_id: &str) -> Result<WindowMeta, ErrorCode>;
    async fn window_snapshot_png(&self, window_id: &str) -> Result<Vec<u8>, ErrorCode>;
    async fn win_ctl(&self, command: WinControlCommand) -> Result<(), ErrorCode>;

    async fn security_status(&self) -> Result<SecurityStatus, ErrorCode>;
    async fn overlay_state(&self) -> Result<OverlayRuntimeState, ErrorCode>;
    async fn security_ctl(&self, command: SecurityControlCommand) -> Result<(), ErrorCode>;

    async fn input_status(&self) -> Result<InputStatus, ErrorCode>;
    async fn input_ctl(&self, command: InputControlCommand) -> Result<(), ErrorCode>;

    async fn clipboard_status(&self) -> Result<ClipboardStatus, ErrorCode>;
    async fn clipboard_text(&self) -> Result<Option<String>, ErrorCode>;
    async fn clipboard_primary(&self) -> Result<Option<String>, ErrorCode>;
    async fn clipboard_ctl(&self, command: ClipboardControlCommand) -> Result<(), ErrorCode>;

    async fn display_status(&self) -> Result<DisplayStatus, ErrorCode>;
    async fn list_output_names(&self) -> Result<Vec<String>, ErrorCode>;
    async fn display_output(&self, name: &str) -> Result<DisplayOutputMeta, ErrorCode>;
    async fn display_ctl(&self, command: DisplayControlCommand) -> Result<(), ErrorCode>;
}

/// Bundled set of the 5 compositor-domain `aP` [`FileServer`] instances sharing one backend.
pub struct CompositorDomainServers {
    pub win: Arc<dyn FileServer>,
    pub security: Arc<dyn FileServer>,
    pub input: Arc<dyn FileServer>,
    pub clipboard: Arc<dyn FileServer>,
    pub display: Arc<dyn FileServer>,
}

impl CompositorDomainServers {
    /// Construct all 5 compositor-domain `FileServer` trees sharing `backend` under `policy`.
    pub fn build<B: SysCompositorBackend + 'static>(
        backend: Arc<B>,
        policy: SysMountPolicy,
    ) -> Self {
        Self {
            win: Arc::new(SysDomainFs::new(
                Arc::new(SysWinDomain::new(Arc::clone(&backend))),
                policy,
            )),
            security: Arc::new(SysDomainFs::new(
                Arc::new(SysSecurityDomain::new(Arc::clone(&backend))),
                policy,
            )),
            input: Arc::new(SysDomainFs::new(
                Arc::new(SysInputDomain::new(Arc::clone(&backend))),
                policy,
            )),
            clipboard: Arc::new(SysDomainFs::new(
                Arc::new(SysClipboardDomain::new(Arc::clone(&backend))),
                policy,
            )),
            display: Arc::new(SysDomainFs::new(
                Arc::new(SysDisplayDomain::new(backend)),
                policy,
            )),
        }
    }

    /// Construct one dedicated `FileServer` instance for a compositor `domain`.
    pub fn server_for_domain<B: SysCompositorBackend + 'static>(
        domain: SysDomain,
        backend: Arc<B>,
        policy: SysMountPolicy,
    ) -> Option<Arc<dyn FileServer>> {
        match domain {
            SysDomain::Win => Some(Arc::new(SysDomainFs::new(
                Arc::new(SysWinDomain::new(backend)),
                policy,
            ))),
            SysDomain::Security => Some(Arc::new(SysDomainFs::new(
                Arc::new(SysSecurityDomain::new(backend)),
                policy,
            ))),
            SysDomain::Input => Some(Arc::new(SysDomainFs::new(
                Arc::new(SysInputDomain::new(backend)),
                policy,
            ))),
            SysDomain::Clipboard => Some(Arc::new(SysDomainFs::new(
                Arc::new(SysClipboardDomain::new(backend)),
                policy,
            ))),
            SysDomain::Display => Some(Arc::new(SysDomainFs::new(
                Arc::new(SysDisplayDomain::new(backend)),
                policy,
            ))),
            SysDomain::Audio | SysDomain::Net | SysDomain::Power => None,
        }
    }

    /// Look up the bundled `FileServer` corresponding to `domain`, if compositor-owned.
    pub fn for_domain(&self, domain: SysDomain) -> Option<Arc<dyn FileServer>> {
        match domain {
            SysDomain::Win => Some(Arc::clone(&self.win)),
            SysDomain::Security => Some(Arc::clone(&self.security)),
            SysDomain::Input => Some(Arc::clone(&self.input)),
            SysDomain::Clipboard => Some(Arc::clone(&self.clipboard)),
            SysDomain::Display => Some(Arc::clone(&self.display)),
            SysDomain::Audio | SysDomain::Net | SysDomain::Power => None,
        }
    }
}

// ---------------------------------------------------------------------------
// 1. /mnt/sys/win
// ---------------------------------------------------------------------------

/// Virtual node inside `/mnt/sys/win`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum WinNode {
    Root,
    Status,
    Events,
    Ctl,
    WindowsDir,
    WindowDir(String),
    WindowMeta(String),
    WindowSnapshot(String),
    WindowCtl(String),
}

/// [`SysDomainTree`] backing `/mnt/sys/win`.
pub struct SysWinDomain<B: SysCompositorBackend> {
    backend: Arc<B>,
}

impl<B: SysCompositorBackend> SysWinDomain<B> {
    /// Construct `/mnt/sys/win` over `backend`.
    pub fn new(backend: Arc<B>) -> Self {
        Self { backend }
    }
}

#[async_trait]
impl<B: SysCompositorBackend + 'static> SysDomainTree for SysWinDomain<B> {
    type Node = WinNode;

    fn root(&self) -> Self::Node {
        WinNode::Root
    }

    fn node_name(&self, node: &Self::Node) -> String {
        match node {
            WinNode::Root => "win".into(),
            WinNode::Status => "status".into(),
            WinNode::Events => "events".into(),
            WinNode::Ctl => "ctl".into(),
            WinNode::WindowsDir => "windows".into(),
            WinNode::WindowDir(id) => id.clone(),
            WinNode::WindowMeta(_) => "meta.json".into(),
            WinNode::WindowSnapshot(_) => "snapshot.png".into(),
            WinNode::WindowCtl(_) => "ctl".into(),
        }
    }

    fn node_spec(&self, node: &Self::Node) -> SysNodeSpec {
        match node {
            WinNode::Root | WinNode::WindowsDir | WinNode::WindowDir(_) => SysNodeSpec::dir(),
            WinNode::Status | WinNode::WindowMeta(_) => SysNodeSpec::read_only_file(),
            WinNode::WindowSnapshot(_) => SysNodeSpec::dynamic_read_only_file(),
            WinNode::Events => SysNodeSpec::event_stream(),
            WinNode::Ctl | WinNode::WindowCtl(_) => SysNodeSpec::write_only_ctl(),
        }
    }

    async fn resolve_child(
        &self,
        parent: &Self::Node,
        name: &str,
    ) -> Result<Self::Node, ErrorCode> {
        match parent {
            WinNode::Root => match name {
                "status" => Ok(WinNode::Status),
                "events" => Ok(WinNode::Events),
                "ctl" => Ok(WinNode::Ctl),
                "windows" => Ok(WinNode::WindowsDir),
                _ => Err(ErrorCode::NotFound),
            },
            WinNode::WindowsDir => {
                if !valid_sys_entry_id(name) {
                    return Err(ErrorCode::NotFound);
                }
                let ids = self.backend.list_window_ids().await?;
                if ids.iter().any(|id| id == name) {
                    Ok(WinNode::WindowDir(name.to_string()))
                } else {
                    Err(ErrorCode::NotFound)
                }
            }
            WinNode::WindowDir(id) => match name {
                "meta.json" => Ok(WinNode::WindowMeta(id.clone())),
                "snapshot.png" => Ok(WinNode::WindowSnapshot(id.clone())),
                "ctl" => Ok(WinNode::WindowCtl(id.clone())),
                _ => Err(ErrorCode::NotFound),
            },
            _ => Err(ErrorCode::NotDirectory),
        }
    }

    async fn read_node(
        &self,
        node: &Self::Node,
        policy: SysMountPolicy,
    ) -> Result<Vec<u8>, ErrorCode> {
        match node {
            WinNode::Root => Ok(join_lines([
                "ctl".into(),
                "events".into(),
                "status".into(),
                "windows".into(),
            ])),
            WinNode::Status => encode_pretty_json(&self.backend.win_status().await?),
            WinNode::WindowsDir => Ok(join_lines(self.backend.list_window_ids().await?)),
            WinNode::WindowDir(_) => Ok(join_lines([
                "ctl".into(),
                "meta.json".into(),
                "snapshot.png".into(),
            ])),
            WinNode::WindowMeta(id) => encode_pretty_json(&self.backend.window_meta(id).await?),
            WinNode::WindowSnapshot(id) => {
                let sec = self.backend.security_status().await?;
                let meta = self.backend.window_meta(id).await?;
                if meta.privacy_shield != PrivacyShieldMode::Normal
                    || sec.lock_state != LockState::Unlocked
                    || sec
                        .secure_input
                        .blocks_sensitive_capture(policy.allow_unverified_capture)
                {
                    return Err(ErrorCode::SecretRedacted);
                }
                self.backend.window_snapshot_png(id).await
            }
            WinNode::Events | WinNode::Ctl | WinNode::WindowCtl(_) => Err(ErrorCode::NoAccess),
        }
    }

    async fn commit_ctl(
        &self,
        node: &Self::Node,
        bytes: &[u8],
        policy: SysMountPolicy,
    ) -> Result<(), ErrorCode> {
        let line = parse_single_line_ctl(bytes)?;
        let cmd = match node {
            WinNode::Ctl => parse_top_win_ctl(&line)?,
            WinNode::WindowCtl(id) => parse_window_ctl(id, &line)?,
            _ => return Err(ErrorCode::NoAccess),
        };
        if matches!(cmd, WinControlCommand::SetPrivacy { .. }) && !policy.privileged_shell {
            return Err(ErrorCode::NoAccess);
        }
        let is_narrowing_only = matches!(
            cmd,
            WinControlCommand::Refresh
                | WinControlCommand::SetPrivacy {
                    mode: PrivacyShieldMode::Sensitive,
                    ..
                }
        );
        if !is_narrowing_only
            && self.backend.security_status().await?.lock_state != LockState::Unlocked
        {
            return Err(ErrorCode::NoAccess);
        }
        self.backend.win_ctl(cmd).await
    }

    fn event_stream(&self) -> Stream {
        self.backend.events(SysDomain::Win).stream()
    }
}

fn parse_privacy_mode_arg(raw: &str) -> Result<PrivacyShieldMode, ErrorCode> {
    match raw {
        "normal" => Ok(PrivacyShieldMode::Normal),
        "sensitive" => Ok(PrivacyShieldMode::Sensitive),
        // `password_input` is compositor-owned and cannot be forged or downgraded via ctl.
        _ => Err(ErrorCode::BadRequest),
    }
}

fn parse_top_win_ctl(line: &str) -> Result<WinControlCommand, ErrorCode> {
    let parts: Vec<&str> = line.split_whitespace().collect();
    match parts.as_slice() {
        ["refresh"] => Ok(WinControlCommand::Refresh),
        ["focus", id] if valid_sys_entry_id(id) => Ok(WinControlCommand::Focus {
            window_id: (*id).to_string(),
        }),
        ["close", id] if valid_sys_entry_id(id) => Ok(WinControlCommand::Close {
            window_id: (*id).to_string(),
        }),
        ["move-column", id, idx] if valid_sys_entry_id(id) => Ok(WinControlCommand::MoveColumn {
            window_id: (*id).to_string(),
            index: idx.parse::<u32>().map_err(|_| ErrorCode::BadRequest)?,
        }),
        ["scroll-to", id] if valid_sys_entry_id(id) => Ok(WinControlCommand::ScrollTo {
            window_id: (*id).to_string(),
        }),
        ["set-privacy", id, mode] if valid_sys_entry_id(id) => Ok(WinControlCommand::SetPrivacy {
            window_id: (*id).to_string(),
            mode: parse_privacy_mode_arg(mode)?,
        }),
        _ => Err(ErrorCode::BadRequest),
    }
}

fn parse_window_ctl(window_id: &str, line: &str) -> Result<WinControlCommand, ErrorCode> {
    let parts: Vec<&str> = line.split_whitespace().collect();
    match parts.as_slice() {
        ["focus"] => Ok(WinControlCommand::Focus {
            window_id: window_id.to_string(),
        }),
        ["close"] => Ok(WinControlCommand::Close {
            window_id: window_id.to_string(),
        }),
        ["maximize"] => Ok(WinControlCommand::Maximize {
            window_id: window_id.to_string(),
        }),
        ["move-column", idx] => Ok(WinControlCommand::MoveColumn {
            window_id: window_id.to_string(),
            index: idx.parse::<u32>().map_err(|_| ErrorCode::BadRequest)?,
        }),
        ["resize", ratio] => {
            let value = ratio.parse::<f32>().map_err(|_| ErrorCode::BadRequest)?;
            if !value.is_finite() || !(0.1..=1.0).contains(&value) {
                return Err(ErrorCode::BadRequest);
            }
            Ok(WinControlCommand::Resize {
                window_id: window_id.to_string(),
                ratio: value,
            })
        }
        ["privacy", mode] => Ok(WinControlCommand::SetPrivacy {
            window_id: window_id.to_string(),
            mode: parse_privacy_mode_arg(mode)?,
        }),
        _ => Err(ErrorCode::BadRequest),
    }
}

// ---------------------------------------------------------------------------
// 2. /mnt/sys/security
// ---------------------------------------------------------------------------

/// Virtual node inside `/mnt/sys/security`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecurityNode {
    Root,
    Status,
    Events,
    SecureInput,
    LockState,
    Overlay,
    Ctl,
}

/// [`SysDomainTree`] backing `/mnt/sys/security`.
pub struct SysSecurityDomain<B: SysCompositorBackend> {
    backend: Arc<B>,
}

impl<B: SysCompositorBackend> SysSecurityDomain<B> {
    /// Construct `/mnt/sys/security` over `backend`.
    pub fn new(backend: Arc<B>) -> Self {
        Self { backend }
    }
}

#[async_trait]
impl<B: SysCompositorBackend + 'static> SysDomainTree for SysSecurityDomain<B> {
    type Node = SecurityNode;

    fn root(&self) -> Self::Node {
        SecurityNode::Root
    }

    fn node_name(&self, node: &Self::Node) -> String {
        match node {
            SecurityNode::Root => "security".into(),
            SecurityNode::Status => "status".into(),
            SecurityNode::Events => "events".into(),
            SecurityNode::SecureInput => "secure_input".into(),
            SecurityNode::LockState => "lock_state".into(),
            SecurityNode::Overlay => "overlay".into(),
            SecurityNode::Ctl => "ctl".into(),
        }
    }

    fn node_spec(&self, node: &Self::Node) -> SysNodeSpec {
        match node {
            SecurityNode::Root => SysNodeSpec::dir(),
            SecurityNode::Status
            | SecurityNode::SecureInput
            | SecurityNode::LockState
            | SecurityNode::Overlay => SysNodeSpec::read_only_file(),
            SecurityNode::Events => SysNodeSpec::event_stream(),
            SecurityNode::Ctl => SysNodeSpec::write_only_ctl(),
        }
    }

    async fn resolve_child(
        &self,
        parent: &Self::Node,
        name: &str,
    ) -> Result<Self::Node, ErrorCode> {
        if *parent != SecurityNode::Root {
            return Err(ErrorCode::NotDirectory);
        }
        match name {
            "status" => Ok(SecurityNode::Status),
            "events" => Ok(SecurityNode::Events),
            "secure_input" => Ok(SecurityNode::SecureInput),
            "lock_state" => Ok(SecurityNode::LockState),
            "overlay" => Ok(SecurityNode::Overlay),
            "ctl" => Ok(SecurityNode::Ctl),
            _ => Err(ErrorCode::NotFound),
        }
    }

    async fn read_node(
        &self,
        node: &Self::Node,
        _policy: SysMountPolicy,
    ) -> Result<Vec<u8>, ErrorCode> {
        match node {
            SecurityNode::Root => Ok(join_lines([
                "ctl".into(),
                "events".into(),
                "lock_state".into(),
                "overlay".into(),
                "secure_input".into(),
                "status".into(),
            ])),
            SecurityNode::Status => encode_pretty_json(&self.backend.security_status().await?),
            SecurityNode::SecureInput => {
                let st = self.backend.security_status().await?;
                Ok(format!("{}\n", st.secure_input.as_str()).into_bytes())
            }
            SecurityNode::LockState => {
                let st = self.backend.security_status().await?;
                Ok(format!("{}\n", st.lock_state.as_str()).into_bytes())
            }
            SecurityNode::Overlay => encode_pretty_json(&self.backend.overlay_state().await?),
            SecurityNode::Events | SecurityNode::Ctl => Err(ErrorCode::NoAccess),
        }
    }

    async fn commit_ctl(
        &self,
        node: &Self::Node,
        bytes: &[u8],
        policy: SysMountPolicy,
    ) -> Result<(), ErrorCode> {
        if *node != SecurityNode::Ctl {
            return Err(ErrorCode::NoAccess);
        }
        let line = parse_single_line_ctl(bytes)?;
        let cmd = if line == "revoke-all" {
            SecurityControlCommand::RevokeAll
        } else if line == "overlay-hide" {
            if !policy.privileged_shell {
                return Err(ErrorCode::NoAccess);
            }
            SecurityControlCommand::OverlayHide
        } else if let Some(rest) = line.strip_prefix("overlay-show ") {
            if !policy.privileged_shell {
                return Err(ErrorCode::NoAccess);
            }
            let spec: OverlayRuntimeState =
                serde_json::from_str(rest.trim()).map_err(|_| ErrorCode::BadRequest)?;
            SecurityControlCommand::OverlayShow(spec)
        } else {
            return Err(ErrorCode::BadRequest);
        };
        if matches!(
            cmd,
            SecurityControlCommand::OverlayShow(_) | SecurityControlCommand::OverlayHide
        ) && !self
            .backend
            .security_status()
            .await?
            .native_overlay_supported
        {
            return Err(ErrorCode::Unsupported);
        }
        self.backend.security_ctl(cmd).await
    }

    fn event_stream(&self) -> Stream {
        self.backend.events(SysDomain::Security).stream()
    }
}

// ---------------------------------------------------------------------------
// 3. /mnt/sys/input
// ---------------------------------------------------------------------------

/// Virtual node inside `/mnt/sys/input`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InputNode {
    Root,
    Status,
    Events,
    IdleSecs,
    Ctl,
}

/// [`SysDomainTree`] backing `/mnt/sys/input`.
pub struct SysInputDomain<B: SysCompositorBackend> {
    backend: Arc<B>,
}

impl<B: SysCompositorBackend> SysInputDomain<B> {
    /// Construct `/mnt/sys/input` over `backend`.
    pub fn new(backend: Arc<B>) -> Self {
        Self { backend }
    }
}

#[async_trait]
impl<B: SysCompositorBackend + 'static> SysDomainTree for SysInputDomain<B> {
    type Node = InputNode;

    fn root(&self) -> Self::Node {
        InputNode::Root
    }

    fn node_name(&self, node: &Self::Node) -> String {
        match node {
            InputNode::Root => "input".into(),
            InputNode::Status => "status".into(),
            InputNode::Events => "events".into(),
            InputNode::IdleSecs => "idle_secs".into(),
            InputNode::Ctl => "ctl".into(),
        }
    }

    fn node_spec(&self, node: &Self::Node) -> SysNodeSpec {
        match node {
            InputNode::Root => SysNodeSpec::dir(),
            InputNode::Status => SysNodeSpec::read_only_file(),
            InputNode::IdleSecs => SysNodeSpec::dynamic_read_only_file(),
            InputNode::Events => SysNodeSpec::event_stream(),
            InputNode::Ctl => SysNodeSpec::write_only_ctl(),
        }
    }

    async fn resolve_child(
        &self,
        parent: &Self::Node,
        name: &str,
    ) -> Result<Self::Node, ErrorCode> {
        if *parent != InputNode::Root {
            return Err(ErrorCode::NotDirectory);
        }
        match name {
            "status" => Ok(InputNode::Status),
            "events" => Ok(InputNode::Events),
            "idle_secs" => Ok(InputNode::IdleSecs),
            "ctl" => Ok(InputNode::Ctl),
            _ => Err(ErrorCode::NotFound),
        }
    }

    async fn read_node(
        &self,
        node: &Self::Node,
        _policy: SysMountPolicy,
    ) -> Result<Vec<u8>, ErrorCode> {
        match node {
            InputNode::Root => Ok(join_lines([
                "ctl".into(),
                "events".into(),
                "idle_secs".into(),
                "status".into(),
            ])),
            InputNode::Status => encode_pretty_json(&self.backend.input_status().await?),
            InputNode::IdleSecs => {
                let st = self.backend.input_status().await?;
                if st.idle_source == SysIdleSource::Unavailable {
                    return Err(ErrorCode::Unsupported);
                }
                let secs = st.idle_secs.ok_or(ErrorCode::Unsupported)?;
                Ok(format!("{secs:.3}\n").into_bytes())
            }
            InputNode::Events | InputNode::Ctl => Err(ErrorCode::NoAccess),
        }
    }

    async fn commit_ctl(
        &self,
        node: &Self::Node,
        bytes: &[u8],
        policy: SysMountPolicy,
    ) -> Result<(), ErrorCode> {
        if *node != InputNode::Ctl {
            return Err(ErrorCode::NoAccess);
        }
        let line = parse_single_line_ctl(bytes)?;
        let cmd = if line == "cancel-all" {
            InputControlCommand::CancelAll
        } else if let Some(rest) = line.strip_prefix("seat-acquire ") {
            let lease_id = rest.trim();
            if !valid_sys_entry_id(lease_id) {
                return Err(ErrorCode::BadRequest);
            }
            InputControlCommand::SeatAcquire {
                lease_id: lease_id.to_string(),
            }
        } else if let Some(rest) = line.strip_prefix("seat-release ") {
            let lease_id = rest.trim();
            if !valid_sys_entry_id(lease_id) {
                return Err(ErrorCode::BadRequest);
            }
            InputControlCommand::SeatRelease {
                lease_id: lease_id.to_string(),
            }
        } else if let Some(rest) = line.strip_prefix("act ") {
            let action: SysInputAction =
                serde_json::from_str(rest.trim()).map_err(|_| ErrorCode::BadRequest)?;
            if !valid_sys_entry_id(&action.lease_id) || action.kind.trim().is_empty() {
                return Err(ErrorCode::BadRequest);
            }
            InputControlCommand::Act(action)
        } else {
            return Err(ErrorCode::BadRequest);
        };
        if matches!(
            cmd,
            InputControlCommand::SeatAcquire { .. } | InputControlCommand::Act(_)
        ) {
            let sec = self.backend.security_status().await?;
            if sec.lock_state != LockState::Unlocked
                || sec
                    .secure_input
                    .blocks_sensitive_capture(policy.allow_unverified_capture)
            {
                return Err(ErrorCode::SecretRedacted);
            }
        }
        if !matches!(cmd, InputControlCommand::CancelAll)
            && !self.backend.input_status().await?.virtual_seat_supported
        {
            return Err(ErrorCode::Unsupported);
        }
        self.backend.input_ctl(cmd).await
    }

    fn event_stream(&self) -> Stream {
        self.backend.events(SysDomain::Input).stream()
    }
}

// ---------------------------------------------------------------------------
// 4. /mnt/sys/clipboard
// ---------------------------------------------------------------------------

/// Virtual node inside `/mnt/sys/clipboard`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClipboardNode {
    Root,
    Status,
    Events,
    Text,
    Primary,
    Ctl,
}

/// [`SysDomainTree`] backing `/mnt/sys/clipboard`.
pub struct SysClipboardDomain<B: SysCompositorBackend> {
    backend: Arc<B>,
}

impl<B: SysCompositorBackend> SysClipboardDomain<B> {
    /// Construct `/mnt/sys/clipboard` over `backend`.
    pub fn new(backend: Arc<B>) -> Self {
        Self { backend }
    }

    async fn ensure_clipboard_readable(&self, policy: SysMountPolicy) -> Result<(), ErrorCode> {
        let sec = self.backend.security_status().await?;
        let clip = self.backend.clipboard_status().await?;
        if clip.sensitive_hint
            || sec.lock_state != LockState::Unlocked
            || sec
                .secure_input
                .blocks_sensitive_capture(policy.allow_unverified_capture)
        {
            return Err(ErrorCode::SecretRedacted);
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SetClipboardTextPayload {
    Raw(String),
    Object { text: String },
}

#[async_trait]
impl<B: SysCompositorBackend + 'static> SysDomainTree for SysClipboardDomain<B> {
    type Node = ClipboardNode;

    fn root(&self) -> Self::Node {
        ClipboardNode::Root
    }

    fn node_name(&self, node: &Self::Node) -> String {
        match node {
            ClipboardNode::Root => "clipboard".into(),
            ClipboardNode::Status => "status".into(),
            ClipboardNode::Events => "events".into(),
            ClipboardNode::Text => "text".into(),
            ClipboardNode::Primary => "primary".into(),
            ClipboardNode::Ctl => "ctl".into(),
        }
    }

    fn node_spec(&self, node: &Self::Node) -> SysNodeSpec {
        match node {
            ClipboardNode::Root => SysNodeSpec::dir(),
            ClipboardNode::Status => SysNodeSpec::read_only_file(),
            ClipboardNode::Text | ClipboardNode::Primary => SysNodeSpec::dynamic_read_only_file(),
            ClipboardNode::Events => SysNodeSpec::event_stream(),
            ClipboardNode::Ctl => SysNodeSpec::write_only_ctl(),
        }
    }

    async fn resolve_child(
        &self,
        parent: &Self::Node,
        name: &str,
    ) -> Result<Self::Node, ErrorCode> {
        if *parent != ClipboardNode::Root {
            return Err(ErrorCode::NotDirectory);
        }
        match name {
            "status" => Ok(ClipboardNode::Status),
            "events" => Ok(ClipboardNode::Events),
            "text" => Ok(ClipboardNode::Text),
            "primary" => Ok(ClipboardNode::Primary),
            "ctl" => Ok(ClipboardNode::Ctl),
            _ => Err(ErrorCode::NotFound),
        }
    }

    async fn read_node(
        &self,
        node: &Self::Node,
        policy: SysMountPolicy,
    ) -> Result<Vec<u8>, ErrorCode> {
        match node {
            ClipboardNode::Root => Ok(join_lines([
                "ctl".into(),
                "events".into(),
                "primary".into(),
                "status".into(),
                "text".into(),
            ])),
            ClipboardNode::Status => encode_pretty_json(&self.backend.clipboard_status().await?),
            ClipboardNode::Text => {
                self.ensure_clipboard_readable(policy).await?;
                Ok(self
                    .backend
                    .clipboard_text()
                    .await?
                    .unwrap_or_default()
                    .into_bytes())
            }
            ClipboardNode::Primary => {
                self.ensure_clipboard_readable(policy).await?;
                Ok(self
                    .backend
                    .clipboard_primary()
                    .await?
                    .unwrap_or_default()
                    .into_bytes())
            }
            ClipboardNode::Events | ClipboardNode::Ctl => Err(ErrorCode::NoAccess),
        }
    }

    async fn commit_ctl(
        &self,
        node: &Self::Node,
        bytes: &[u8],
        _policy: SysMountPolicy,
    ) -> Result<(), ErrorCode> {
        if *node != ClipboardNode::Ctl {
            return Err(ErrorCode::NoAccess);
        }
        let line = parse_single_line_ctl(bytes)?;
        let cmd = if line == "clear" {
            ClipboardControlCommand::Clear
        } else if let Some(rest) = line.strip_prefix("set-text ") {
            let parsed: SetClipboardTextPayload =
                serde_json::from_str(rest.trim()).map_err(|_| ErrorCode::BadRequest)?;
            let text = match parsed {
                SetClipboardTextPayload::Raw(s) | SetClipboardTextPayload::Object { text: s } => s,
            };
            ClipboardControlCommand::SetText(text)
        } else {
            return Err(ErrorCode::BadRequest);
        };
        if matches!(cmd, ClipboardControlCommand::SetText(_))
            && self.backend.security_status().await?.lock_state != LockState::Unlocked
        {
            return Err(ErrorCode::SecretRedacted);
        }
        self.backend.clipboard_ctl(cmd).await
    }

    fn event_stream(&self) -> Stream {
        self.backend.events(SysDomain::Clipboard).stream()
    }
}

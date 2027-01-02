//! Shell-only `SCM_RIGHTS` Texture-in-Tile surface frame & input transport (`ADR-0076`).
//!
//! Exports a strictly bounded, typed Unix-socket protocol shared between `apps/alan-comp`
//! (compositor server) and `apps/alan-gui` (fullscreen `Board` Shell client):
//! - Socket path: `$XDG_RUNTIME_DIR/alan/sys/sys-surface-bridge.sock` (`0700` dir, `0600` socket).
//! - Shell-only: **never** mounted into any Agent `aP` namespace.
//! - Same-UID fail-closed enforcement (`SO_PEERCRED` on Linux, `getpeereid` on macOS).
//! - Zero-copy GPU `DMA-BUF` or `wl_shm` file descriptors transferred via `SCM_RIGHTS` with
//!   `FD_CLOEXEC` and immediate [`std::os::fd::OwnedFd`] ownership.

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[cfg(unix)]
use serde::de::DeserializeOwned;
#[cfg(unix)]
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
#[cfg(unix)]
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
#[cfg(unix)]
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(unix)]
use tokio::net::{UnixListener, UnixStream};
#[cfg(unix)]
use tokio::sync::Mutex;

#[cfg(unix)]
use crate::scm_rights::{
    current_effective_uid, open_lock_file_nofollow, recv_framed_with_fds, send_framed_with_fds,
    try_lock_exclusive_nonblocking, verify_peer_uid,
};

/// Window bounding rectangle in compositor logical coordinates.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WindowRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

fn valid_surface_entry_id(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 128
        && raw != "."
        && raw != ".."
        && !raw.contains('/')
        && !raw.contains('\\')
        && !raw.contains('\0')
        && raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Canonical Shell-only Unix socket filename inside `$XDG_RUNTIME_DIR/alan/sys/`.
pub const SURFACE_BRIDGE_SOCKET_NAME: &str = "sys-surface-bridge.sock";

/// Wire protocol version for the Texture-in-Tile surface bridge.
pub const SURFACE_BRIDGE_PROTOCOL_VERSION: u32 = 1;

/// Maximum serialized JSON payload bytes per framed surface-bridge message (64 KiB).
pub const MAX_SURFACE_BRIDGE_MSG_BYTES: usize = 64 * 1024;

/// Maximum ancillary file descriptors attached to one message (up to 4 DMA-BUF planes).
pub const MAX_SURFACE_BRIDGE_FDS: usize = 4;

/// Maximum allowed surface width or height in logical/physical pixels.
pub const MAX_SURFACE_DIMENSION: u32 = 16_384;

/// Maximum UTF-8 byte length for a single `TextCommit` IME event.
pub const MAX_ROUTED_TEXT_BYTES: usize = 4096;

/// Errors returned by the Texture-in-Tile surface bridge transport and validation layer.
#[derive(Debug, Error)]
pub enum SurfaceBridgeError {
    /// Peer cleanly closed the Unix socket at a frame boundary.
    #[error("surface bridge connection closed")]
    Closed,
    /// Underlying OS or Unix-socket I/O failure.
    #[error("surface bridge I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// JSON serialization or deserialization failure.
    #[error("surface bridge JSON error: {0}")]
    Json(#[from] serde_json::Error),
    /// Connected peer UID did not match the local effective UID.
    #[error("surface bridge peer UID mismatch (expected {expected}, got {actual})")]
    PeerUidMismatch { expected: u32, actual: u32 },
    /// Frame payload exceeded [`MAX_SURFACE_BRIDGE_MSG_BYTES`].
    #[error("surface bridge frame length {len} exceeds maximum {max} bytes")]
    FrameTooLarge { len: usize, max: usize },
    /// Zero-byte frame payload is invalid.
    #[error("surface bridge frame payload must not be empty")]
    EmptyFrame,
    /// Attached `SCM_RIGHTS` descriptor count exceeded [`MAX_SURFACE_BRIDGE_FDS`].
    #[error("surface bridge ancillary fd count {count} exceeds maximum {max}")]
    TooManyFds { count: usize, max: usize },
    /// Kernel truncated ancillary control data (`MSG_CTRUNC`).
    #[error("surface bridge ancillary control data truncated (MSG_CTRUNC)")]
    ControlTruncated,
    /// Attached fd count did not match the message's buffer/redaction contract.
    #[error("surface bridge fd count mismatch (expected {expected}, got {actual})")]
    FdCountMismatch { expected: usize, actual: usize },
    /// Protocol version mismatch during handshake.
    #[error("unsupported surface bridge protocol version {actual} (expected {expected})")]
    UnsupportedProtocolVersion { expected: u32, actual: u32 },
    /// Semantic validation error on a wire message.
    #[error("invalid surface bridge message: {0}")]
    InvalidMessage(String),
}

/// Kernel-attested credentials of a connected surface-bridge Unix socket peer.
#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerCredentials {
    pub uid: u32,
    pub gid: u32,
    pub pid: Option<u32>,
}

/// Pixel formats supported by Texture-in-Tile frame descriptors (all 32-bit packed formats).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfacePixelFormat {
    Argb8888,
    Xrgb8888,
    Abgr8888,
    Xbgr8888,
}

/// Wayland `wl_surface.set_buffer_transform` orientation applied to present a raw buffer upright.
///
/// Mirrors `smithay::utils::Transform` (`transform_point_in` mapping raw buffer pixels `(u, v)`
/// to upright surface coordinates): rotations are clockwise in screen (y-down) coordinates, and
/// `Flipped*` applies a horizontal mirror after rotation (`scale(-1, 1)` around center in GSK).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceTransform {
    #[default]
    Normal,
    Rotate90,
    Rotate180,
    Rotate270,
    Flipped,
    Flipped90,
    Flipped180,
    Flipped270,
}

impl SurfaceTransform {
    /// Returns `true` when no rotation or flip is needed (`SurfaceTransform::Normal`).
    pub const fn is_normal(&self) -> bool {
        matches!(self, Self::Normal)
    }

    /// Returns `true` when the transform swaps width and height (90° or 270° variants).
    pub const fn swaps_axes(self) -> bool {
        matches!(
            self,
            Self::Rotate90 | Self::Rotate270 | Self::Flipped90 | Self::Flipped270
        )
    }

    /// Returns `true` for the four horizontally flipped transform variants.
    pub const fn is_flipped(self) -> bool {
        matches!(
            self,
            Self::Flipped | Self::Flipped90 | Self::Flipped180 | Self::Flipped270
        )
    }

    /// Clockwise rotation angle in degrees (`0.0`, `90.0`, `180.0`, or `270.0`).
    pub const fn clockwise_degrees(self) -> f32 {
        match self {
            Self::Normal | Self::Flipped => 0.0,
            Self::Rotate90 | Self::Flipped90 => 90.0,
            Self::Rotate180 | Self::Flipped180 => 180.0,
            Self::Rotate270 | Self::Flipped270 => 270.0,
        }
    }

    /// Post-transform dimensions `(width, height)` for a raw buffer of size `(width, height)`.
    pub const fn transformed_size(self, width: u32, height: u32) -> (u32, u32) {
        if self.swaps_axes() {
            (height, width)
        } else {
            (width, height)
        }
    }
}

/// Single DMA-BUF plane offset and stride metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DmaBufPlane {
    pub offset: u32,
    pub stride: u32,
}

/// Backing buffer metadata describing the ancillary fds attached to a [`SurfaceFrameDescriptor`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SurfaceBufferKind {
    /// Zero-copy GPU DMA-BUF frame (`planes.len()` fds attached in `1..=4`, unless redacted).
    DmaBuf {
        fourcc: u32,
        modifier: u64,
        planes: Vec<DmaBufPlane>,
    },
    /// Shared-memory `wl_shm` fallback frame (`1` fd attached, unless redacted).
    Shm { stride: u32, offset: u32, size: u32 },
}

/// Descriptor for one rendered external Wayland surface frame exported to the `Board` Shell.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SurfaceFrameDescriptor {
    pub window_id: String,
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    pub format: SurfacePixelFormat,
    pub buffer: SurfaceBufferKind,
    /// Optional sub-rectangle within the post-transform frame (in upright buffer pixels) matching
    /// the client's `xdg_surface` window geometry (e.g. excluding CSD drop-shadow margins on
    /// zero-copy `DMA-BUF` frames). When `None`, the full post-transform frame is presented.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_rect: Option<WindowRect>,
    /// Wayland `wl_surface.set_buffer_transform` required to present the raw buffer upright.
    #[serde(default, skip_serializing_if = "SurfaceTransform::is_normal")]
    pub transform: SurfaceTransform,
    /// When `true`, Privacy Shield redacted this frame and **zero** fds may be attached.
    pub privacy_redacted: bool,
}

impl SurfaceFrameDescriptor {
    /// Exact number of `SCM_RIGHTS` file descriptors required for this frame.
    pub fn expected_fd_count(&self) -> usize {
        if self.privacy_redacted {
            return 0;
        }
        match &self.buffer {
            SurfaceBufferKind::DmaBuf { planes, .. } => planes.len(),
            SurfaceBufferKind::Shm { .. } => 1,
        }
    }

    /// Validate all structural bounds and invariants fail-closed.
    pub fn validate(&self) -> Result<(), SurfaceBridgeError> {
        validate_entry_id("window_id", &self.window_id)?;
        validate_dimension("width", self.width)?;
        validate_dimension("height", self.height)?;
        if !self.scale.is_finite() || self.scale <= 0.0 || self.scale > 16.0 {
            return Err(SurfaceBridgeError::InvalidMessage(format!(
                "scale must be finite in (0, 16], got {}",
                self.scale
            )));
        }
        if let Some(rect) = self.content_rect {
            if rect.x < 0 || rect.y < 0 || rect.width == 0 || rect.height == 0 {
                return Err(SurfaceBridgeError::InvalidMessage(format!(
                    "content_rect must have x>=0, y>=0, width>0, height>0, got {rect:?}"
                )));
            }
            let (post_w, post_h) = self.transform.transformed_size(self.width, self.height);
            let x_end = u64::from(rect.x as u32).saturating_add(u64::from(rect.width));
            let y_end = u64::from(rect.y as u32).saturating_add(u64::from(rect.height));
            if x_end > u64::from(post_w) || y_end > u64::from(post_h) {
                return Err(SurfaceBridgeError::InvalidMessage(format!(
                    "content_rect {rect:?} exceeds transformed frame bounds {post_w}x{post_h}"
                )));
            }
        }
        match &self.buffer {
            SurfaceBufferKind::DmaBuf { planes, .. } => {
                if planes.is_empty() || planes.len() > MAX_SURFACE_BRIDGE_FDS {
                    return Err(SurfaceBridgeError::InvalidMessage(format!(
                        "dmabuf planes count must be in 1..={MAX_SURFACE_BRIDGE_FDS}, got {}",
                        planes.len()
                    )));
                }
                for (idx, plane) in planes.iter().enumerate() {
                    if plane.stride == 0 {
                        return Err(SurfaceBridgeError::InvalidMessage(format!(
                            "dmabuf plane {idx} stride must be > 0"
                        )));
                    }
                }
            }
            SurfaceBufferKind::Shm {
                stride,
                offset,
                size,
            } => {
                let min_stride = u64::from(self.width).saturating_mul(4);
                if u64::from(*stride) < min_stride {
                    return Err(SurfaceBridgeError::InvalidMessage(format!(
                        "shm stride {stride} is smaller than width * 4 ({min_stride})"
                    )));
                }
                let needed = u64::from(*offset)
                    .saturating_add(u64::from(*stride).saturating_mul(u64::from(self.height)));
                if *size == 0 || u64::from(*size) < needed {
                    return Err(SurfaceBridgeError::InvalidMessage(format!(
                        "shm size {size} is smaller than required {needed} bytes"
                    )));
                }
            }
        }
        Ok(())
    }
}

/// Top-layer `xdg_popup` anchor state synchronized with `Board` tile positions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PopupSurfaceState {
    pub popup_id: String,
    pub parent_window_id: String,
    pub rect: WindowRect,
    pub visible: bool,
}

impl PopupSurfaceState {
    /// Validate popup and parent window identifiers and geometry bounds.
    pub fn validate(&self) -> Result<(), SurfaceBridgeError> {
        validate_entry_id("popup_id", &self.popup_id)?;
        validate_entry_id("parent_window_id", &self.parent_window_id)?;
        if self.rect.width > MAX_SURFACE_DIMENSION || self.rect.height > MAX_SURFACE_DIMENSION {
            return Err(SurfaceBridgeError::InvalidMessage(format!(
                "popup dimensions {}x{} exceed maximum {MAX_SURFACE_DIMENSION}",
                self.rect.width, self.rect.height
            )));
        }
        Ok(())
    }
}

/// Messages sent from `alan-comp` (compositor) to `alan-gui` (`Board` Shell).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CompositorToShellMessage {
    /// Handshake acknowledgement from the compositor.
    HelloAck {
        protocol_version: u32,
        compositor: String,
    },
    /// New external surface frame ready for Texture-in-Tile import.
    FrameReady(SurfaceFrameDescriptor),
    /// External Wayland window was unmapped/destroyed.
    WindowRemoved { window_id: String },
    /// Synchronized top-layer `xdg_popup` anchor update.
    PopupAnchor(PopupSurfaceState),
}

impl CompositorToShellMessage {
    /// Exact number of `SCM_RIGHTS` file descriptors required for this message.
    pub fn expected_fd_count(&self) -> usize {
        match self {
            Self::FrameReady(desc) => desc.expected_fd_count(),
            Self::HelloAck { .. } | Self::WindowRemoved { .. } | Self::PopupAnchor(_) => 0,
        }
    }

    /// Validate message structure and protocol invariants fail-closed.
    pub fn validate(&self) -> Result<(), SurfaceBridgeError> {
        match self {
            Self::HelloAck {
                protocol_version,
                compositor,
            } => {
                validate_protocol_version(*protocol_version)?;
                validate_label("compositor", compositor)
            }
            Self::FrameReady(desc) => desc.validate(),
            Self::WindowRemoved { window_id } => validate_entry_id("window_id", window_id),
            Self::PopupAnchor(popup) => popup.validate(),
        }
    }
}

/// Pointer, keyboard, scroll, and IME input events routed from a focused `Board` tile to `alan-comp`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RoutedInputEvent {
    PointerMotion {
        window_id: String,
        x: f64,
        y: f64,
        time_ms: u32,
    },
    PointerButton {
        window_id: String,
        button: u32,
        pressed: bool,
        time_ms: u32,
    },
    PointerAxis {
        window_id: String,
        dx: f64,
        dy: f64,
        time_ms: u32,
    },
    KeyboardFocus {
        window_id: Option<String>,
    },
    /// Key press/release using a Linux evdev keycode (`input-event-codes.h`, e.g. `KEY_A = 30`,
    /// matching `PointerButton` evdev codes; Wayland/XKB compositors add the `+8` offset).
    Key {
        window_id: String,
        keycode: u32,
        pressed: bool,
        time_ms: u32,
    },
    TextCommit {
        window_id: String,
        text: String,
    },
}

impl RoutedInputEvent {
    /// Validate routed input identifiers, numeric finiteness, and text bounds.
    pub fn validate(&self) -> Result<(), SurfaceBridgeError> {
        match self {
            Self::PointerMotion {
                window_id, x, y, ..
            } => {
                validate_entry_id("window_id", window_id)?;
                if !x.is_finite() || !y.is_finite() {
                    return Err(SurfaceBridgeError::InvalidMessage(
                        "pointer motion coordinates must be finite".to_string(),
                    ));
                }
                Ok(())
            }
            Self::PointerButton { window_id, .. } | Self::Key { window_id, .. } => {
                validate_entry_id("window_id", window_id)
            }
            Self::PointerAxis {
                window_id, dx, dy, ..
            } => {
                validate_entry_id("window_id", window_id)?;
                if !dx.is_finite() || !dy.is_finite() {
                    return Err(SurfaceBridgeError::InvalidMessage(
                        "pointer axis deltas must be finite".to_string(),
                    ));
                }
                Ok(())
            }
            Self::KeyboardFocus { window_id } => {
                if let Some(id) = window_id {
                    validate_entry_id("window_id", id)?;
                }
                Ok(())
            }
            Self::TextCommit { window_id, text } => {
                validate_entry_id("window_id", window_id)?;
                if text.len() > MAX_ROUTED_TEXT_BYTES {
                    return Err(SurfaceBridgeError::InvalidMessage(format!(
                        "text_commit payload {} bytes exceeds maximum {MAX_ROUTED_TEXT_BYTES}",
                        text.len()
                    )));
                }
                if text.as_bytes().contains(&0) {
                    return Err(SurfaceBridgeError::InvalidMessage(
                        "text_commit payload must not contain NUL bytes".to_string(),
                    ));
                }
                Ok(())
            }
        }
    }
}

/// Messages sent from `alan-gui` (`Board` Shell) to `alan-comp` (compositor).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ShellToCompositorMessage {
    /// Initial protocol handshake from the Shell.
    Hello {
        protocol_version: u32,
        shell_name: String,
    },
    /// Synchronize a `Board` tile's logical size, screen origin, visibility, and Direct Scanout eligibility.
    SetTileGeometry {
        window_id: String,
        width: u32,
        height: u32,
        screen_x: i32,
        screen_y: i32,
        visible: bool,
        direct_scanout_eligible: bool,
    },
    /// Explicit frame release / backpressure acknowledgement for a received frame sequence.
    ReleaseFrame { window_id: String, seq: u64 },
    /// Forward pointer, keyboard, scroll, or IME input to the target external window.
    RouteInput(RoutedInputEvent),
}

impl ShellToCompositorMessage {
    /// Validate message structure and protocol invariants fail-closed.
    pub fn validate(&self) -> Result<(), SurfaceBridgeError> {
        match self {
            Self::Hello {
                protocol_version,
                shell_name,
            } => {
                validate_protocol_version(*protocol_version)?;
                validate_label("shell_name", shell_name)
            }
            Self::SetTileGeometry {
                window_id,
                width,
                height,
                ..
            } => {
                validate_entry_id("window_id", window_id)?;
                validate_dimension("width", *width)?;
                validate_dimension("height", *height)
            }
            Self::ReleaseFrame { window_id, .. } => validate_entry_id("window_id", window_id),
            Self::RouteInput(event) => event.validate(),
        }
    }
}

fn validate_protocol_version(version: u32) -> Result<(), SurfaceBridgeError> {
    if version != SURFACE_BRIDGE_PROTOCOL_VERSION {
        return Err(SurfaceBridgeError::UnsupportedProtocolVersion {
            expected: SURFACE_BRIDGE_PROTOCOL_VERSION,
            actual: version,
        });
    }
    Ok(())
}

fn validate_entry_id(field: &str, value: &str) -> Result<(), SurfaceBridgeError> {
    if !valid_surface_entry_id(value) {
        return Err(SurfaceBridgeError::InvalidMessage(format!(
            "invalid {field}: {value:?}"
        )));
    }
    Ok(())
}

fn validate_dimension(field: &str, value: u32) -> Result<(), SurfaceBridgeError> {
    if value == 0 || value > MAX_SURFACE_DIMENSION {
        return Err(SurfaceBridgeError::InvalidMessage(format!(
            "{field} must be in 1..={MAX_SURFACE_DIMENSION}, got {value}"
        )));
    }
    Ok(())
}

fn validate_label(field: &str, value: &str) -> Result<(), SurfaceBridgeError> {
    if value.is_empty() || value.len() > 128 || value.chars().any(|c| c.is_control()) {
        return Err(SurfaceBridgeError::InvalidMessage(format!(
            "invalid {field}: must be 1..=128 non-control characters"
        )));
    }
    Ok(())
}

/// Shell-only Unix socket listener bound at `<socket_dir>/sys-surface-bridge.sock` (`0700`/`0600`).
///
/// Acquires an exclusive non-blocking `flock` on `sys-surface-bridge.sock.lock` (`0600`) so a
/// second listener in the same directory fails closed with `AddrInUse` instead of unlinking a live
/// listener's socket, verifies same-UID peer credentials on every accepted connection, and removes
/// the socket file on [`Drop`] only if its `(dev, ino)` still matches.
#[cfg(unix)]
pub struct SurfaceBridgeListener {
    socket_path: PathBuf,
    socket_identity: (u64, u64),
    listener: UnixListener,
    expected_uid: u32,
    _lock_file: std::fs::File,
}

#[cfg(unix)]
impl SurfaceBridgeListener {
    /// Bind `sys-surface-bridge.sock` (`0600`) inside `socket_dir` (`0700`).
    pub fn bind(socket_dir: impl AsRef<Path>) -> Result<Self, SurfaceBridgeError> {
        let dir = socket_dir.as_ref();
        if let Ok(meta) = std::fs::symlink_metadata(dir) {
            if !meta.file_type().is_dir() {
                return Err(SurfaceBridgeError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!(
                        "refusing to bind surface bridge in non-directory {}",
                        dir.display()
                    ),
                )));
            }
        } else {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;

        let lock_path = dir.join(format!("{SURFACE_BRIDGE_SOCKET_NAME}.lock"));
        if let Ok(meta) = std::fs::symlink_metadata(&lock_path)
            && !meta.file_type().is_file()
        {
            return Err(SurfaceBridgeError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "refusing to use non-regular lock path {}",
                    lock_path.display()
                ),
            )));
        }
        let lock_file = open_lock_file_nofollow(&lock_path)?;
        std::fs::set_permissions(&lock_path, std::fs::Permissions::from_mode(0o600))?;
        if !try_lock_exclusive_nonblocking(lock_file.as_fd())? {
            return Err(SurfaceBridgeError::Io(std::io::Error::new(
                std::io::ErrorKind::AddrInUse,
                format!(
                    "surface bridge socket already owned by a live listener in {}",
                    dir.display()
                ),
            )));
        }

        let socket_path = dir.join(SURFACE_BRIDGE_SOCKET_NAME);
        if let Ok(meta) = std::fs::symlink_metadata(&socket_path) {
            if !meta.file_type().is_socket() {
                return Err(SurfaceBridgeError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!(
                        "refusing to replace non-socket path {}",
                        socket_path.display()
                    ),
                )));
            }
            std::fs::remove_file(&socket_path)?;
        }

        let listener = UnixListener::bind(&socket_path)?;
        std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600))?;
        let bound_meta = std::fs::symlink_metadata(&socket_path)?;
        let socket_identity = (bound_meta.dev(), bound_meta.ino());

        Ok(Self {
            socket_path,
            socket_identity,
            listener,
            expected_uid: current_effective_uid(),
            _lock_file: lock_file,
        })
    }

    /// Return the bound socket path (`<socket_dir>/sys-surface-bridge.sock`).
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Override the expected peer UID (for fail-closed mismatch tests).
    #[cfg(test)]
    pub(crate) fn set_expected_uid_for_test(&mut self, uid: u32) {
        self.expected_uid = uid;
    }

    /// Accept one Shell connection and verify same-UID peer credentials fail-closed.
    pub async fn accept(
        &self,
    ) -> Result<(SurfaceBridgeStream, PeerCredentials), SurfaceBridgeError> {
        let (stream, _) = self.listener.accept().await?;
        let creds = verify_peer_uid(&stream, self.expected_uid)?;
        Ok((SurfaceBridgeStream::new(stream, creds), creds))
    }
}

#[cfg(unix)]
impl Drop for SurfaceBridgeListener {
    fn drop(&mut self) {
        if let Ok(meta) = std::fs::symlink_metadata(&self.socket_path)
            && meta.file_type().is_socket()
            && (meta.dev(), meta.ino()) == self.socket_identity
        {
            let _ = std::fs::remove_file(&self.socket_path);
        }
    }
}

/// Authenticated bidirectional framed `SCM_RIGHTS` stream for the Texture-in-Tile surface bridge.
///
/// Uses independent send and receive locks so an `Arc<SurfaceBridgeStream>` supports full-duplex
/// concurrent send + receive while preventing same-direction frame or `SCM_RIGHTS` interleaving.
/// Cancelling a send or receive mid-frame poisons that direction fail-closed (`BrokenPipe`).
#[cfg(unix)]
pub struct SurfaceBridgeStream {
    stream: UnixStream,
    creds: PeerCredentials,
    send_lock: Mutex<()>,
    recv_lock: Mutex<()>,
    send_poisoned: AtomicBool,
    recv_poisoned: AtomicBool,
}

#[cfg(unix)]
impl SurfaceBridgeStream {
    fn new(stream: UnixStream, creds: PeerCredentials) -> Self {
        Self {
            stream,
            creds,
            send_lock: Mutex::new(()),
            recv_lock: Mutex::new(()),
            send_poisoned: AtomicBool::new(false),
            recv_poisoned: AtomicBool::new(false),
        }
    }

    /// Connect to a compositor's `sys-surface-bridge.sock` and verify same-UID peer credentials.
    pub async fn connect(socket_path: impl AsRef<Path>) -> Result<Self, SurfaceBridgeError> {
        let path = socket_path.as_ref();
        let meta = std::fs::symlink_metadata(path)?;
        if !meta.file_type().is_socket() {
            return Err(SurfaceBridgeError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("refusing to connect to non-socket path {}", path.display()),
            )));
        }
        let stream = UnixStream::connect(path).await?;
        Self::from_unix_stream(stream)
    }

    /// Wrap an already-connected [`UnixStream`] after verifying same-UID peer credentials.
    pub fn from_unix_stream(stream: UnixStream) -> Result<Self, SurfaceBridgeError> {
        let creds = verify_peer_uid(&stream, current_effective_uid())?;
        Ok(Self::new(stream, creds))
    }

    /// Return kernel-attested peer credentials verified at connection establishment.
    pub const fn peer_credentials(&self) -> PeerCredentials {
        self.creds
    }

    /// Send an arbitrary JSON-serializable message with `0..=MAX_SURFACE_BRIDGE_FDS` fds.
    pub async fn send_with_fds<T: Serialize>(
        &self,
        msg: &T,
        fds: &[BorrowedFd<'_>],
    ) -> Result<(), SurfaceBridgeError> {
        let payload = serde_json::to_vec(msg)?;
        let _guard = self.send_lock.lock().await;
        if self.send_poisoned.load(Ordering::Acquire) {
            return Err(SurfaceBridgeError::Io(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "surface bridge send stream poisoned after incomplete or cancelled write",
            )));
        }
        send_framed_with_fds(&self.stream, &payload, fds, &self.send_poisoned).await
    }

    /// Receive an arbitrary JSON-deserializable message plus any `SCM_RIGHTS` [`OwnedFd`]s.
    pub async fn recv_with_fds<T: DeserializeOwned>(
        &self,
    ) -> Result<(T, Vec<OwnedFd>), SurfaceBridgeError> {
        let (payload, fds) = {
            let _guard = self.recv_lock.lock().await;
            if self.recv_poisoned.load(Ordering::Acquire) {
                return Err(SurfaceBridgeError::Io(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "surface bridge receive stream poisoned after incomplete or cancelled read",
                )));
            }
            recv_framed_with_fds(&self.stream, &self.recv_poisoned).await?
        };
        let msg = serde_json::from_slice(&payload)?;
        Ok((msg, fds))
    }

    /// Send a validated [`CompositorToShellMessage`], enforcing exact fd-count and redaction rules.
    pub async fn send_compositor_message(
        &self,
        msg: &CompositorToShellMessage,
        fds: &[BorrowedFd<'_>],
    ) -> Result<(), SurfaceBridgeError> {
        msg.validate()?;
        let expected = msg.expected_fd_count();
        if fds.len() != expected {
            return Err(SurfaceBridgeError::FdCountMismatch {
                expected,
                actual: fds.len(),
            });
        }
        self.send_with_fds(msg, fds).await
    }

    /// Receive and validate a [`CompositorToShellMessage`] plus its exact expected [`OwnedFd`]s.
    pub async fn recv_compositor_message(
        &self,
    ) -> Result<(CompositorToShellMessage, Vec<OwnedFd>), SurfaceBridgeError> {
        let (msg, fds): (CompositorToShellMessage, Vec<OwnedFd>) = self.recv_with_fds().await?;
        msg.validate()?;
        let expected = msg.expected_fd_count();
        if fds.len() != expected {
            return Err(SurfaceBridgeError::FdCountMismatch {
                expected,
                actual: fds.len(),
            });
        }
        Ok((msg, fds))
    }

    /// Send a validated [`ShellToCompositorMessage`] (always zero attached fds).
    pub async fn send_shell_message(
        &self,
        msg: &ShellToCompositorMessage,
    ) -> Result<(), SurfaceBridgeError> {
        msg.validate()?;
        self.send_with_fds(msg, &[]).await
    }

    /// Receive and validate a [`ShellToCompositorMessage`], rejecting any unexpected fds.
    pub async fn recv_shell_message(&self) -> Result<ShellToCompositorMessage, SurfaceBridgeError> {
        let (msg, fds): (ShellToCompositorMessage, Vec<OwnedFd>) = self.recv_with_fds().await?;
        if !fds.is_empty() {
            return Err(SurfaceBridgeError::FdCountMismatch {
                expected: 0,
                actual: fds.len(),
            });
        }
        msg.validate()?;
        Ok(msg)
    }
}

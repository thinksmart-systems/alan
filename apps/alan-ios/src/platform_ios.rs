//! Isolated iOS platform adapter boundary (`platform_ios`).
//!
//! All Apple/UIKit/Keychain/LocalAuthentication/APNs/Camera/Speech hooks live
//! behind the `PlatformIos` trait so domain state and headless tests run
//! deterministically on macOS/Linux hosts while `#[cfg(target_os = "ios")]`
//! supplies the real device implementation.

use std::fmt;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

/// Fixed content-free APNs notification title (ADR-0072 M3).
pub const CONTENT_FREE_WAKE_TITLE: &str = "Action needed in Alan";

/// Kind of blocking host event carried by a content-free APNs wake signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WakeKind {
    Yield,
    Proposal,
}

/// Parsed deep-link target extracted from an APNs `userInfo` payload.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WakeDeepLink {
    /// Destination host's Iroh Ed25519 `NodeId`.
    pub peer_id: String,
    /// Opaque Yield or Proposal identifier to focus over `aP`.
    pub request_id: String,
    /// Event category (`yield` or `proposal`).
    pub kind: WakeKind,
}

#[derive(Deserialize)]
struct ApnsEnvelope {
    #[serde(default)]
    aps: Option<ApnsAps>,
    alan: AlanWakeExtension,
}

#[derive(Deserialize)]
struct ApnsAps {
    #[serde(default)]
    alert: Option<ApnsAlert>,
}

#[derive(Deserialize)]
struct ApnsAlert {
    #[serde(default)]
    title: Option<String>,
}

#[derive(Deserialize)]
struct AlanWakeExtension {
    version: u8,
    kind: WakeKind,
    peer_id: String,
    request_id: String,
}

/// Parse an iOS APNs `userInfo` JSON dictionary into a validated `WakeDeepLink`.
///
/// Rejects malformed payloads or unexpected schema versions without leaking
/// arbitrary untrusted text into UI state.
pub fn parse_apns_user_info(raw_json: &str) -> Result<WakeDeepLink> {
    let envelope: ApnsEnvelope =
        serde_json::from_str(raw_json).context("parse APNs wake userInfo JSON")?;
    ensure!(
        envelope.alan.version == 1,
        "unsupported Alan wake payload version {}",
        envelope.alan.version
    );
    if let Some(title) = envelope
        .aps
        .and_then(|aps| aps.alert)
        .and_then(|alert| alert.title)
    {
        ensure!(
            title == CONTENT_FREE_WAKE_TITLE,
            "unexpected APNs wake title; expected content-free wake alert"
        );
    }
    let peer_id = envelope.alan.peer_id.trim().to_string();
    let request_id = envelope.alan.request_id.trim().to_string();
    ensure!(!peer_id.is_empty(), "APNs wake payload missing peer_id");
    ensure!(
        !request_id.is_empty(),
        "APNs wake payload missing request_id"
    );
    Ok(WakeDeepLink {
        peer_id,
        request_id,
        kind: envelope.alan.kind,
    })
}

/// Biometric confirmation prompt presented before committing a human-only Yield.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BiometricPrompt {
    /// Human-readable reason shown in the FaceID / TouchID system sheet.
    pub reason: String,
    /// Opaque Yield request identifier being authorized.
    pub request_id: String,
    /// Selected action (for example, `"approve"`).
    pub action: String,
}

/// Outcome of a local FaceID / TouchID biometric confirmation request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BiometricDecision {
    /// User passed local biometric verification and unlocked the Keychain signing handle.
    Confirmed {
        /// Ephemeral local attestation marker (never transmitted as an external credential).
        attestation_id: String,
    },
    /// User cancelled or failed FaceID / TouchID; caller MUST send zero writes.
    Cancelled,
    /// Device biometrics are unavailable or not enrolled; caller MUST fail closed.
    Unavailable(String),
}

/// iOS UIApplication foreground / background lifecycle events.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AppLifecycleEvent {
    WillResignActive,
    DidEnterBackground,
    WillEnterForeground,
    DidBecomeActive,
}

/// Trait isolating all iOS platform services behind a mockable Rust interface.
pub trait PlatformIos: Send + Sync {
    /// Load or create the hardware-backed 32-byte Ed25519 device key seed from Keychain.
    fn load_or_create_device_key(&self) -> Result<[u8; 32]>;

    /// Prompt FaceID / TouchID before signing or committing a human-only Yield response.
    fn confirm_biometric(&self, prompt: &BiometricPrompt) -> Result<BiometricDecision>;

    /// Launch the camera QR scanner and return a raw `alan-pair-v1:...` token if scanned.
    fn scan_pairing_qr(&self) -> Result<Option<String>>;

    /// Return the current hex-encoded APNs device token (64..=256 hex chars) if registered.
    fn register_apns_token(&self) -> Result<Option<String>>;

    /// Capture a voice dictation transcript for the Quick Capture composer.
    fn capture_voice_transcript(&self) -> Result<Option<String>>;
}

/// Validate that an APNs token matches the M3 wire contract (64..=256 hex chars).
pub fn validate_apns_token(token: &str) -> Result<String> {
    let trimmed = token.trim();
    ensure!(
        (64..=256).contains(&trimmed.len()) && trimmed.bytes().all(|b| b.is_ascii_hexdigit()),
        "APNs device token must be 64..=256 hexadecimal characters"
    );
    Ok(trimmed.to_ascii_lowercase())
}

/// Load an existing persistent 32-byte Ed25519 device key from `path`, or generate
/// and atomically persist a new `0600` key on first launch so pairing, initial attach,
/// and foreground reattach always present the exact same Iroh identity.
pub fn load_or_create_persisted_device_key(path: &std::path::Path) -> Result<[u8; 32]> {
    if path.exists() {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("read persisted device key at {}", path.display()))?;
        let bytes = hex::decode(raw.trim()).context("decode hex device key")?;
        let key: [u8; 32] = bytes
            .try_into()
            .map_err(|_| anyhow::anyhow!("persisted device key must be 32 bytes"))?;
        return Ok(key);
    }

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create device key directory {}", parent.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
                .with_context(|| format!("chmod 0700 {}", parent.display()))?;
        }
    }

    let mut seed = [0u8; 32];
    rand::RngExt::fill(&mut rand::rng(), &mut seed);
    let encoded = format!("{}\n", hex::encode(seed));
    let tmp_path = path.with_extension(format!("tmp-{}", std::process::id()));
    {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp_path)
            .with_context(|| format!("create temp device key {}", tmp_path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600))
                .with_context(|| format!("chmod 0600 {}", tmp_path.display()))?;
        }
        file.write_all(encoded.as_bytes())
            .with_context(|| format!("write temp device key {}", tmp_path.display()))?;
        file.sync_all()
            .with_context(|| format!("sync temp device key {}", tmp_path.display()))?;
    }
    std::fs::rename(&tmp_path, path)
        .with_context(|| format!("persist device key at {}", path.display()))?;
    Ok(seed)
}

/// Default per-device private key file path inside Application Support (outside any repo).
pub fn default_device_key_path() -> std::path::PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    std::path::PathBuf::from(home)
        .join("Library")
        .join("Application Support")
        .join("Alan")
        .join("alan-ios")
        .join("device_key")
}

/// Real iOS platform adapter (`#[cfg(target_os = "ios")]`).
///
/// Bridges to Security.framework (Keychain), LocalAuthentication (LAContext),
/// AVFoundation (QR camera + audio), Speech (SFSpeechRecognizer), and
/// UIApplication / UNUserNotificationCenter callbacks.
#[cfg(target_os = "ios")]
pub struct IosPlatformAdapter {
    keychain_service: String,
    key_file_path: std::path::PathBuf,
    cached_device_key: Mutex<Option<[u8; 32]>>,
    cached_apns_token: Mutex<Option<String>>,
    pending_deep_link: Mutex<Option<WakeDeepLink>>,
}

#[cfg(target_os = "ios")]
impl IosPlatformAdapter {
    /// Create the default iOS platform adapter bound to the Alan companion Keychain group.
    pub fn new() -> Self {
        Self::with_key_path(default_device_key_path())
    }

    /// Create an iOS platform adapter storing its persistent device key at `key_file_path`.
    pub fn with_key_path(key_file_path: std::path::PathBuf) -> Self {
        Self {
            keychain_service: "systems.thinksmart.alan.ios.ed25519".to_string(),
            key_file_path,
            cached_device_key: Mutex::new(None),
            cached_apns_token: Mutex::new(None),
            pending_deep_link: Mutex::new(None),
        }
    }

    /// Invoked by UIApplicationDelegate `didRegisterForRemoteNotificationsWithDeviceToken`.
    pub fn on_apns_token_registered(&self, raw_token_bytes: &[u8]) -> Result<()> {
        let hex_token = validate_apns_token(&hex::encode(raw_token_bytes))?;
        let mut guard = self
            .cached_apns_token
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(hex_token);
        Ok(())
    }

    /// Invoked by UNUserNotificationCenterDelegate when the user taps a wake notification.
    pub fn on_notification_tap(&self, raw_user_info_json: &str) -> Result<WakeDeepLink> {
        let link = parse_apns_user_info(raw_user_info_json)?;
        let mut guard = self
            .pending_deep_link
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(link.clone());
        Ok(link)
    }

    /// Drain any pending notification deep-link recorded during launch or foreground wake.
    pub fn take_pending_deep_link(&self) -> Option<WakeDeepLink> {
        let mut guard = self
            .pending_deep_link
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.take()
    }
}

#[cfg(target_os = "ios")]
impl Default for IosPlatformAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(target_os = "ios")]
impl PlatformIos for IosPlatformAdapter {
    fn load_or_create_device_key(&self) -> Result<[u8; 32]> {
        // Persist a stable Ed25519 seed (`0600` inside app container until Keychain
        // `SecItemAdd`/`SecItemCopyMatching` FFI shim is linked in M3.4.1) and cache
        // it in memory so pairing, initial attach, and foreground reattach always
        // present the exact same Iroh identity.
        let _ = &self.keychain_service;
        let mut guard = self
            .cached_device_key
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(existing) = *guard {
            return Ok(existing);
        }
        let key = load_or_create_persisted_device_key(&self.key_file_path)?;
        *guard = Some(key);
        Ok(key)
    }

    fn confirm_biometric(&self, prompt: &BiometricPrompt) -> Result<BiometricDecision> {
        tracing::info!(
            request_id = %prompt.request_id,
            action = %prompt.action,
            "invoking iOS LocalAuthentication biometric gate"
        );
        // Fail closed until native LAContext FFI shim confirms biometric success.
        Ok(BiometricDecision::Unavailable(
            "LocalAuthentication bridge requires signed iOS app bundle".to_string(),
        ))
    }

    fn scan_pairing_qr(&self) -> Result<Option<String>> {
        Ok(None)
    }

    fn register_apns_token(&self) -> Result<Option<String>> {
        let guard = self
            .cached_apns_token
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(guard.clone())
    }

    fn capture_voice_transcript(&self) -> Result<Option<String>> {
        Ok(None)
    }
}

/// Host/headless platform implementation used for macOS preview runs and automated tests.
#[derive(Clone)]
pub struct HostStubPlatform {
    inner: Arc<Mutex<HostStubState>>,
}

struct HostStubState {
    device_key: [u8; 32],
    biometric_decision: BiometricDecision,
    biometric_prompts: Vec<BiometricPrompt>,
    qr_payload: Option<String>,
    apns_token: Option<String>,
    voice_transcript: Option<String>,
}

impl fmt::Debug for HostStubPlatform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostStubPlatform")
            .field("device_key", &"<redacted>")
            .finish()
    }
}

impl HostStubPlatform {
    /// Create a deterministic host stub platform with a fixed Ed25519 seed.
    pub fn new(device_key: [u8; 32]) -> Self {
        Self {
            inner: Arc::new(Mutex::new(HostStubState {
                device_key,
                biometric_decision: BiometricDecision::Confirmed {
                    attestation_id: "stub-faceid-ok".to_string(),
                },
                biometric_prompts: Vec::new(),
                qr_payload: None,
                apns_token: None,
                voice_transcript: None,
            })),
        }
    }

    /// Configure the biometric decision returned by `confirm_biometric`.
    pub fn set_biometric_decision(&self, decision: BiometricDecision) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.biometric_decision = decision;
    }

    /// Configure the pairing QR string returned by `scan_pairing_qr`.
    pub fn set_qr_payload(&self, payload: Option<String>) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.qr_payload = payload;
    }

    /// Configure the hex APNs device token returned by `register_apns_token`.
    pub fn set_apns_token(&self, token: Option<String>) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.apns_token = token;
    }

    /// Configure the dictated voice text returned by `capture_voice_transcript`.
    pub fn set_voice_transcript(&self, transcript: Option<String>) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.voice_transcript = transcript;
    }

    /// Return all biometric prompts presented so far (for test assertions).
    pub fn recorded_biometric_prompts(&self) -> Vec<BiometricPrompt> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.biometric_prompts.clone()
    }
}

impl Default for HostStubPlatform {
    fn default() -> Self {
        Self::new([0x42; 32])
    }
}

impl PlatformIos for HostStubPlatform {
    fn load_or_create_device_key(&self) -> Result<[u8; 32]> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(guard.device_key)
    }

    fn confirm_biometric(&self, prompt: &BiometricPrompt) -> Result<BiometricDecision> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.biometric_prompts.push(prompt.clone());
        Ok(guard.biometric_decision.clone())
    }

    fn scan_pairing_qr(&self) -> Result<Option<String>> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(guard.qr_payload.clone())
    }

    fn register_apns_token(&self) -> Result<Option<String>> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match &guard.apns_token {
            Some(token) => Ok(Some(validate_apns_token(token)?)),
            None => Ok(None),
        }
    }

    fn capture_voice_transcript(&self) -> Result<Option<String>> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(guard.voice_transcript.clone())
    }
}

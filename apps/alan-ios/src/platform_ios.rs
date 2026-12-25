//! Isolated iOS platform adapter boundary (`platform_ios`).
//!
//! All Apple/UIKit/Keychain/LocalAuthentication/APNs/Camera/Speech hooks live
//! behind the `PlatformIos` trait so domain state and headless tests run
//! deterministically on macOS/Linux hosts while `#[cfg(target_os = "ios")]`
//! supplies the real device implementation.

use std::fmt;
use std::sync::{Arc, Mutex, OnceLock};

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

    /// Open an external URL via the OS (e.g., `itms-services://` for native iOS OTA install).
    fn open_url(&self, url: &str) -> Result<()>;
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

static REGISTERED_APNS_TOKEN: OnceLock<Mutex<Option<String>>> = OnceLock::new();

fn registered_apns_token_slot() -> &'static Mutex<Option<String>> {
    REGISTERED_APNS_TOKEN.get_or_init(|| Mutex::new(None))
}

/// Record the raw APNs device token delivered by iOS `UIApplicationDelegate`
/// `didRegisterForRemoteNotificationsWithDeviceToken` so the live platform adapter
/// supplies it during `owner_mobile` pairing.
pub fn record_registered_apns_token(raw_token_bytes: &[u8]) -> Result<String> {
    let hex_token = validate_apns_token(&hex::encode(raw_token_bytes))?;
    let mut guard = registered_apns_token_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = Some(hex_token.clone());
    Ok(hex_token)
}

/// Read the latest APNs device token recorded by native iOS registration callbacks.
pub fn current_registered_apns_token() -> Option<String> {
    registered_apns_token_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

static PENDING_VOICE_TRANSCRIPT: OnceLock<Mutex<Option<String>>> = OnceLock::new();

fn pending_voice_transcript_slot() -> &'static Mutex<Option<String>> {
    PENDING_VOICE_TRANSCRIPT.get_or_init(|| Mutex::new(None))
}

/// Record a voice transcript produced by iOS `SFSpeechRecognizer` / `AVAudioEngine`.
pub fn record_voice_transcript(transcript: String) {
    let trimmed = transcript.trim().to_string();
    if trimmed.is_empty() {
        return;
    }
    let mut guard = pending_voice_transcript_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = Some(trimmed);
}

/// Drain any pending voice transcript captured by native speech recognition.
pub fn take_recorded_voice_transcript() -> Option<String> {
    pending_voice_transcript_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take()
}

/// Default per-device private key file path inside Application Support (outside any repo).
pub fn default_device_key_path() -> std::path::PathBuf {
    default_app_support_dir().join("device_key")
}

/// Default persisted paired-host record path inside Application Support (outside any repo).
pub fn default_paired_host_path() -> std::path::PathBuf {
    default_app_support_dir().join("paired_host.json")
}

/// Default persisted wake-bridge registration config path inside Application Support (`0600`).
pub fn default_wake_config_path() -> std::path::PathBuf {
    default_app_support_dir().join("wake_config.json")
}

fn default_app_support_dir() -> std::path::PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    std::path::PathBuf::from(home)
        .join("Library")
        .join("Application Support")
        .join("Alan")
        .join("alan-ios")
}

/// Persist a JSON value atomically with `0600` permissions (creating `0700` parent dirs).
pub fn write_private_json<T: Serialize>(path: &std::path::Path, value: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create private directory {}", parent.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
                .with_context(|| format!("chmod 0700 {}", parent.display()))?;
        }
    }
    let encoded = serde_json::to_vec_pretty(value).context("serialize private JSON")?;
    let tmp_path = path.with_extension(format!("tmp-{}", std::process::id()));
    {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp_path)
            .with_context(|| format!("create temp file {}", tmp_path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600))
                .with_context(|| format!("chmod 0600 {}", tmp_path.display()))?;
        }
        file.write_all(&encoded)
            .with_context(|| format!("write temp file {}", tmp_path.display()))?;
        file.sync_all()
            .with_context(|| format!("sync temp file {}", tmp_path.display()))?;
    }
    std::fs::rename(&tmp_path, path).with_context(|| {
        format!(
            "atomically rename {} to {}",
            tmp_path.display(),
            path.display()
        )
    })?;
    Ok(())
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
        let hex_token = record_registered_apns_token(raw_token_bytes)?;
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
        evaluate_ios_local_authentication(&prompt.reason, &prompt.request_id)
    }

    fn scan_pairing_qr(&self) -> Result<Option<String>> {
        present_ios_qr_scanner()
    }

    fn register_apns_token(&self) -> Result<Option<String>> {
        if let Some(token) = current_registered_apns_token() {
            let mut guard = self
                .cached_apns_token
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *guard = Some(token.clone());
            return Ok(Some(token));
        }
        request_ios_remote_notification_registration();
        let guard = self
            .cached_apns_token
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(guard.clone().or_else(current_registered_apns_token))
    }

    fn capture_voice_transcript(&self) -> Result<Option<String>> {
        if let Some(transcript) = take_recorded_voice_transcript() {
            return Ok(Some(transcript));
        }
        anyhow::bail!(
            "Voice dictation requires iOS Speech permission or native dictation input; type in the Quick Capture field"
        )
    }

    fn open_url(&self, url: &str) -> Result<()> {
        open_ios_url(url)
    }
}

#[cfg(target_os = "ios")]
unsafe extern "C" {
    fn alan_ios_present_qr_scanner(
        ctx: *mut std::ffi::c_void,
        cb: extern "C" fn(*mut std::ffi::c_void, std::ffi::c_int, *const std::ffi::c_char),
    );
}

#[cfg(target_os = "ios")]
type QrScanOutcome = std::result::Result<Option<String>, String>;

#[cfg(target_os = "ios")]
extern "C" fn qr_scanner_callback(
    ctx: *mut std::ffi::c_void,
    status: std::ffi::c_int,
    utf8_text: *const std::ffi::c_char,
) {
    if ctx.is_null() {
        return;
    }
    // SAFETY: `ctx` was created via `Box::into_raw` in `present_ios_qr_scanner` and the ObjC
    // scanner guarantees `cb` is invoked at most once.
    let tx = unsafe { Box::from_raw(ctx.cast::<std::sync::mpsc::SyncSender<QrScanOutcome>>()) };
    let text = if utf8_text.is_null() {
        None
    } else {
        // SAFETY: ObjC passes a valid NUL-terminated UTF-8 string pointer when non-null.
        unsafe { std::ffi::CStr::from_ptr(utf8_text) }
            .to_str()
            .ok()
            .map(str::to_owned)
    };
    let outcome = match status {
        1 => Ok(text),
        2 => Err(text.unwrap_or_else(|| "QR scanner failed".to_string())),
        _ => Ok(None),
    };
    let _ = tx.send(outcome);
}

#[cfg(target_os = "ios")]
fn present_ios_qr_scanner() -> Result<Option<String>> {
    let (tx, rx) = std::sync::mpsc::sync_channel::<QrScanOutcome>(1);
    let ctx = Box::into_raw(Box::new(tx)).cast::<std::ffi::c_void>();
    // SAFETY: `ctx` owns the boxed sender and `qr_scanner_callback` reclaims it exactly once.
    unsafe {
        alan_ios_present_qr_scanner(ctx, qr_scanner_callback);
    }
    match rx.recv() {
        Ok(Ok(payload)) => Ok(payload),
        Ok(Err(message)) => anyhow::bail!("{message}"),
        Err(_) => Ok(None),
    }
}

#[cfg(target_os = "ios")]
fn open_ios_url(url: &str) -> Result<()> {
    use block2::RcBlock;
    use objc2::msg_send;
    use objc2::rc::autoreleasepool;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2_foundation::NSString;

    let trimmed = url.trim();
    ensure!(!trimmed.is_empty(), "cannot open empty URL");

    autoreleasepool(|_| {
        let ns_url_cls = AnyClass::get(c"NSURL").context("NSURL class unavailable")?;
        let initial_str = NSString::from_str(trimmed);
        // SAFETY: `NSURL URLWithString:` is a standard Foundation class method returning nil for invalid URLs.
        let validated: *mut AnyObject =
            unsafe { msg_send![ns_url_cls, URLWithString: &*initial_str] };
        ensure!(!validated.is_null(), "invalid URL `{trimmed}`");

        let op_queue_cls =
            AnyClass::get(c"NSOperationQueue").context("NSOperationQueue class unavailable")?;
        let owned_url = trimmed.to_string();
        let block = RcBlock::new(move || {
            let Some(url_cls) = AnyClass::get(c"NSURL") else {
                return;
            };
            let Some(dict_cls) = AnyClass::get(c"NSDictionary") else {
                return;
            };
            let Some(app_cls) = AnyClass::get(c"UIApplication") else {
                return;
            };
            let ns_str = NSString::from_str(&owned_url);
            // SAFETY: Runs on NSOperationQueue.mainQueue; UIApplication.sharedApplication
            // openURL:options:completionHandler: accepts a valid NSURL, empty NSDictionary,
            // and nullable completion handler pointer.
            unsafe {
                let ns_url: *mut AnyObject = msg_send![url_cls, URLWithString: &*ns_str];
                let options: *mut AnyObject = msg_send![dict_cls, dictionary];
                let shared: *mut AnyObject = msg_send![app_cls, sharedApplication];
                if !ns_url.is_null() && !options.is_null() && !shared.is_null() {
                    let null_handler: *const AnyObject = std::ptr::null();
                    let _: () = msg_send![
                        shared,
                        openURL: ns_url,
                        options: options,
                        completionHandler: null_handler
                    ];
                }
            }
        });
        // SAFETY: `NSOperationQueue.mainQueue` and `addOperationWithBlock:` are thread-safe Foundation APIs.
        unsafe {
            let main_queue: *mut AnyObject = msg_send![op_queue_cls, mainQueue];
            if !main_queue.is_null() {
                let _: () = msg_send![main_queue, addOperationWithBlock: &*block];
            }
        }
        Ok(())
    })
}

#[cfg(target_os = "ios")]
fn request_ios_remote_notification_registration() {
    use block2::RcBlock;
    use objc2::msg_send;
    use objc2::rc::autoreleasepool;
    use objc2::runtime::{AnyClass, AnyObject};

    autoreleasepool(|_| {
        let Some(op_queue_cls) = AnyClass::get(c"NSOperationQueue") else {
            return;
        };
        let block = RcBlock::new(|| {
            let Some(app_cls) = AnyClass::get(c"UIApplication") else {
                return;
            };
            // SAFETY: Dispatched onto NSOperationQueue.mainQueue; `UIApplication.sharedApplication`
            // and `registerForRemoteNotifications` are UIKit main-thread APIs.
            unsafe {
                let shared: *mut AnyObject = msg_send![app_cls, sharedApplication];
                if !shared.is_null() {
                    let _: () = msg_send![shared, registerForRemoteNotifications];
                }
            }
        });
        // SAFETY: `NSOperationQueue.mainQueue` and `addOperationWithBlock:` are thread-safe Foundation APIs.
        unsafe {
            let main_queue: *mut AnyObject = msg_send![op_queue_cls, mainQueue];
            if !main_queue.is_null() {
                let _: () = msg_send![main_queue, addOperationWithBlock: &*block];
            }
        }
    });
}

#[cfg(target_os = "ios")]
#[link(name = "LocalAuthentication", kind = "framework")]
unsafe extern "C" {}

#[cfg(target_os = "ios")]
fn evaluate_ios_local_authentication(reason: &str, request_id: &str) -> Result<BiometricDecision> {
    use block2::RcBlock;
    use objc2::msg_send;
    use objc2::rc::autoreleasepool;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2_foundation::{NSError, NSString};

    const LA_POLICY_BIOMETRICS: isize = 1;
    const LA_POLICY_DEVICE_OWNER: isize = 2;
    const LA_ERROR_USER_CANCEL: isize = -2;
    const LA_ERROR_SYSTEM_CANCEL: isize = -4;
    const LA_ERROR_APP_CANCEL: isize = -9;

    autoreleasepool(|_| {
        let Some(cls) = AnyClass::get(c"LAContext") else {
            return Ok(BiometricDecision::Unavailable(
                "LocalAuthentication LAContext class unavailable".to_string(),
            ));
        };

        // SAFETY: `LAContext` is a standard Apple LocalAuthentication Objective-C class
        // supporting `new`, `canEvaluatePolicy:error:`, and `evaluatePolicy:localizedReason:reply:`.
        let context: *mut AnyObject = unsafe { msg_send![cls, new] };
        if context.is_null() {
            return Ok(BiometricDecision::Unavailable(
                "failed to allocate LAContext".to_string(),
            ));
        }

        let mut error_ptr: *mut NSError = std::ptr::null_mut();
        // SAFETY: `context` is a valid non-null `LAContext` instance; `error_ptr` is a valid out-pointer.
        let can_biometrics: Bool = unsafe {
            msg_send![context, canEvaluatePolicy: LA_POLICY_BIOMETRICS, error: &mut error_ptr]
        };
        let policy = if can_biometrics.as_bool() {
            LA_POLICY_BIOMETRICS
        } else {
            error_ptr = std::ptr::null_mut();
            // SAFETY: `context` is a valid non-null `LAContext` instance; `error_ptr` is a valid out-pointer.
            let can_owner: Bool = unsafe {
                msg_send![context, canEvaluatePolicy: LA_POLICY_DEVICE_OWNER, error: &mut error_ptr]
            };
            if !can_owner.as_bool() {
                // SAFETY: `context` was allocated with `new` and must be released before returning.
                unsafe {
                    let _: () = msg_send![context, release];
                }
                return Ok(BiometricDecision::Unavailable(
                    "biometrics and device passcode authentication are unavailable".to_string(),
                ));
            }
            LA_POLICY_DEVICE_OWNER
        };

        let (tx, rx) = std::sync::mpsc::sync_channel::<BiometricDecision>(1);
        let req_id = request_id.to_string();
        let reply_block = RcBlock::new(move |success: Bool, err: *mut NSError| {
            autoreleasepool(|_| {
                let decision = if success.as_bool() {
                    BiometricDecision::Confirmed {
                        attestation_id: format!("la-confirmed-{req_id}"),
                    }
                } else if !err.is_null() {
                    // SAFETY: `err` is a valid non-null `NSError` pointer passed by LocalAuthentication.
                    let code: isize = unsafe { msg_send![err, code] };
                    if matches!(
                        code,
                        LA_ERROR_USER_CANCEL | LA_ERROR_SYSTEM_CANCEL | LA_ERROR_APP_CANCEL
                    ) {
                        BiometricDecision::Cancelled
                    } else {
                        BiometricDecision::Unavailable(format!(
                            "LocalAuthentication failed (code {code})"
                        ))
                    }
                } else {
                    BiometricDecision::Cancelled
                };
                let _ = tx.send(decision);
            });
        });

        let ns_reason = NSString::from_str(reason);
        // SAFETY: `context`, `ns_reason`, and `reply_block` are valid Objective-C objects/blocks
        // for the duration of `evaluatePolicy:localizedReason:reply:`.
        unsafe {
            let _: () = msg_send![
                context,
                evaluatePolicy: policy,
                localizedReason: &*ns_reason,
                reply: &*reply_block
            ];
        }

        let decision = rx
            .recv_timeout(std::time::Duration::from_secs(60))
            .unwrap_or(BiometricDecision::Cancelled);

        // SAFETY: `context` was allocated with `new` and is released after evaluation completes.
        unsafe {
            let _: () = msg_send![context, release];
        }
        Ok(decision)
    })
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
    opened_urls: Vec<String>,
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
                opened_urls: Vec::new(),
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

    /// Return all URLs opened via [`PlatformIos::open_url`] (for test assertions).
    pub fn recorded_opened_urls(&self) -> Vec<String> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.opened_urls.clone()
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

    fn open_url(&self, url: &str) -> Result<()> {
        let trimmed = url.trim();
        ensure!(!trimmed.is_empty(), "cannot open empty URL");
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.opened_urls.push(trimmed.to_string());
        Ok(())
    }
}

//! Pluggable Host credential backends with explicit trust-level reporting (`ADR-0076`).
//!
//! Replaces direct plaintext-only file I/O inside `SecretStore` with a [`CredentialBackend`]
//! trait supporting:
//! - [`EnvelopeCredentialBackend`] (`secrets.enc`, AES-256-GCM authenticated envelope unlocked
//!   by a Host-private `0600` session/hardware-sealed key — default AlanOS store rather than
//!   same-UID enumerable `org.freedesktop.secrets`),
//! - [`SystemdCredsCredentialBackend`] (`secrets.cred`, TPM2/host-key sealing via
//!   `systemd-creds encrypt`/`decrypt` over stdio without exposing plaintext on argv), and
//! - [`LocalTomlCredentialBackend`] (`secrets.toml`, `0600` atomic fallback that explicitly
//!   discloses its `host_private_plaintext` trust level).

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use anyhow::{Context, Result, bail, ensure};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use rand::RngExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::secret_store::SECRET_STORE_FILE_NAME;

const SECRET_ENC_FILE_NAME: &str = "secrets.enc";
const SECRET_CRED_FILE_NAME: &str = "secrets.cred";
const ENVELOPE_VERSION: u16 = 1;
const SYSTEMD_CREDS_DOC_VERSION: u16 = 1;
const ENVELOPE_CIPHER: &str = "aes-256-gcm";
const ENVELOPE_AAD_PREFIX: &str = "alan-secret-store";
const KEY_DERIVATION_DOMAIN: &[u8] = b"alan-secret-store-key-v1\0";
const MIN_KEY_MATERIAL_BYTES: usize = 32;
const MAX_KEY_FILE_BYTES: usize = 64 * 1024;
const MAX_STORE_FILE_BYTES: usize = 4 * 1024 * 1024;
const SYSTEMD_CREDS_TIMEOUT: Duration = Duration::from_secs(10);

/// Environment override selecting the active [`CredentialBackend`] (`systemd-creds`, `envelope`,
/// or `toml`).
pub const ENV_CREDENTIAL_BACKEND: &str = "ALAN_CREDENTIAL_BACKEND";
/// Absolute path to a `0600` regular file carrying >= 32 bytes of key material for `secrets.enc`.
pub const ENV_CREDENTIAL_KEY_FILE: &str = "ALAN_CREDENTIAL_KEY_FILE";
/// Optional override for the `systemd-creds` executable path.
pub const ENV_SYSTEMD_CREDS_BIN: &str = "ALAN_SYSTEMD_CREDS_BIN";
/// Optional key mode passed to `systemd-creds --with-key=` (`auto`, `tpm2`, or `host`).
pub const ENV_SYSTEMD_CREDS_KEY_MODE: &str = "ALAN_SYSTEMD_CREDS_KEY_MODE";

/// Explicit security trust posture of a Host [`CredentialBackend`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialTrustLevel {
    /// Hardware-sealed credential store (e.g. `systemd-creds` with TPM2/LUKS2 or Secure Enclave).
    HardwareSealed,
    /// Host-private AES-256-GCM envelope (`secrets.enc`) unlocked per session without shared D-Bus
    /// Secret Service exposure.
    SessionEnvelope,
    /// Host-private `0600` plaintext TOML (`secrets.toml`) protected only by OS filesystem ACLs.
    HostPrivatePlaintext,
    /// Shared desktop keyring (`org.freedesktop.secrets`) enumerable by same-UID processes.
    SharedSessionKeyring,
}

impl CredentialTrustLevel {
    /// Canonical snake_case wire label for diagnostics and JSON status output.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HardwareSealed => "hardware_sealed",
            Self::SessionEnvelope => "session_envelope",
            Self::HostPrivatePlaintext => "host_private_plaintext",
            Self::SharedSessionKeyring => "shared_session_keyring",
        }
    }

    /// Plain-English security disclosure surfaced to users for non-hardware backends.
    pub const fn disclosure(self) -> &'static str {
        match self {
            Self::HardwareSealed => {
                "Hardware-sealed Host credential store; raw secrets never enter Agent namespaces or shared keyrings."
            }
            Self::SessionEnvelope => {
                "AES-256-GCM envelope encrypted at rest (secrets.enc) with a Host-private key; not backed by a hardware TPM."
            }
            Self::HostPrivatePlaintext => {
                "Lower-trust 0600 plaintext file (secrets.toml); configure ALAN_CREDENTIAL_KEY_FILE (secrets.enc) or systemd-creds for at-rest encryption."
            }
            Self::SharedSessionKeyring => {
                "Lower-trust shared session keyring (org.freedesktop.secrets); same-UID processes may enumerate unlocked entries."
            }
        }
    }
}

/// Structured, secret-free report describing the active Host credential backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialBackendReport {
    pub backend_id: String,
    pub trust_level: CredentialTrustLevel,
    pub disclosure: String,
    pub encrypted_at_rest: bool,
    pub shared_with_same_uid_session: bool,
}

/// Serializable Host credential payload preserving both stored values and `revoked` tombstones.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CredentialState {
    #[serde(default)]
    pub secrets: BTreeMap<String, String>,
    /// Retain explicit logout tombstones across fallback stores and process restarts.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub revoked: BTreeSet<String>,
}

/// Pluggable persistence backend underlying [`crate::SecretStore`].
pub trait CredentialBackend: Send + Sync {
    /// Report backend identity and explicit security trust level (never includes secrets).
    fn report(&self) -> CredentialBackendReport;

    /// Lock filename placed inside the Host credentials directory for cross-process serialization.
    fn lock_file_name(&self) -> &'static str;

    /// Read the full credential state (secrets + `revoked` tombstones), returning an empty state
    /// when the backing file does not exist yet.
    fn read_state(&self) -> Result<CredentialState>;

    /// Atomically replace the backing credential store (or remove it when completely empty).
    fn write_state(&self, state: &CredentialState) -> Result<()>;
}

/// Provenance of the key material unlocking [`EnvelopeCredentialBackend`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvelopeKeySource {
    /// Hardware-backed / TPM-sealed key unlocked into private session memory (e.g. AlanOS boot).
    HardwareSealedKeyFile,
    /// Host-private `0600` key file on disk (`ALAN_CREDENTIAL_KEY_FILE`).
    SessionKeyFile,
    /// Caller-supplied in-memory 32-byte key (session unlock or deterministic tests).
    InMemoryKey,
}

impl EnvelopeKeySource {
    const fn as_str(self) -> &'static str {
        match self {
            Self::HardwareSealedKeyFile => "hardware_sealed_key_file",
            Self::SessionKeyFile => "session_key_file",
            Self::InMemoryKey => "in_memory_key",
        }
    }

    const fn trust_level(self) -> CredentialTrustLevel {
        match self {
            Self::HardwareSealedKeyFile => CredentialTrustLevel::HardwareSealed,
            Self::SessionKeyFile | Self::InMemoryKey => CredentialTrustLevel::SessionEnvelope,
        }
    }
}

/// Key sealing mode passed to `systemd-creds --with-key=`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemdCredsKeyMode {
    Auto,
    Tpm2,
    Host,
}

impl SystemdCredsKeyMode {
    const fn cli_value(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Tpm2 => "tpm2",
            Self::Host => "host",
        }
    }

    /// Credential name cryptographically bound into the `systemd-creds` authenticated header.
    const fn credential_name(self) -> &'static str {
        match self {
            Self::Auto => "alan-secrets-auto",
            Self::Tpm2 => "alan-secrets-tpm2",
            Self::Host => "alan-secrets-host",
        }
    }

    fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Ok(Self::Auto),
            "tpm2" => Ok(Self::Tpm2),
            "host" => Ok(Self::Host),
            other => bail!(
                "invalid {ENV_SYSTEMD_CREDS_KEY_MODE} `{other}` (expected `auto`, `tpm2`, or `host`)"
            ),
        }
    }

    const fn trust_level(self) -> CredentialTrustLevel {
        match self {
            Self::Tpm2 => CredentialTrustLevel::HardwareSealed,
            // `auto` may silently fall back to the software host key on systems without TPM2,
            // so report `SessionEnvelope` unless TPM2 sealing is explicitly required.
            Self::Auto | Self::Host => CredentialTrustLevel::SessionEnvelope,
        }
    }

    const fn disclosure(self) -> &'static str {
        match self {
            Self::Tpm2 => CredentialTrustLevel::HardwareSealed.disclosure(),
            Self::Auto => {
                "systemd-creds (--with-key=auto): uses TPM2 when available, otherwise falls back to host-key sealing; set ALAN_SYSTEMD_CREDS_KEY_MODE=tpm2 to require hardware TPM2."
            }
            Self::Host => {
                "systemd-creds (--with-key=host): sealed with the machine host key, not hardware TPM2."
            }
        }
    }
}

/// Host-private `0600` plaintext TOML backend (`secrets.toml`).
#[derive(Debug, Clone)]
pub struct LocalTomlCredentialBackend {
    credentials_dir: PathBuf,
}

impl LocalTomlCredentialBackend {
    pub fn new(credentials_dir: PathBuf) -> Result<Self> {
        validate_safe_absolute_path("Host credential directory", &credentials_dir)?;
        Ok(Self { credentials_dir })
    }

    pub(crate) fn file_path(&self) -> Result<PathBuf> {
        let path = self.credentials_dir.join(SECRET_STORE_FILE_NAME);
        validate_safe_absolute_path("secret store path", &path)?;
        Ok(path)
    }
}

impl CredentialBackend for LocalTomlCredentialBackend {
    fn report(&self) -> CredentialBackendReport {
        let trust_level = CredentialTrustLevel::HostPrivatePlaintext;
        CredentialBackendReport {
            backend_id: "host_toml".to_string(),
            trust_level,
            disclosure: trust_level.disclosure().to_string(),
            encrypted_at_rest: false,
            shared_with_same_uid_session: false,
        }
    }

    fn lock_file_name(&self) -> &'static str {
        "secrets.toml.lock"
    }

    fn read_state(&self) -> Result<CredentialState> {
        let path = self.file_path()?;
        let Some(bytes) = read_regular_file_nofollow(&path, MAX_STORE_FILE_BYTES)? else {
            return Ok(CredentialState::default());
        };
        let bytes = Zeroizing::new(bytes);
        let content = std::str::from_utf8(&bytes)
            .with_context(|| format!("secret store {} is not valid UTF-8", path.display()))?;
        toml::from_str(content)
            .with_context(|| format!("failed to parse secret store {}", path.display()))
    }

    fn write_state(&self, state: &CredentialState) -> Result<()> {
        let path = self.file_path()?;
        if state.secrets.is_empty() && state.revoked.is_empty() {
            return remove_file_and_sync_dir(&path, &self.credentials_dir);
        }
        let rendered = Zeroizing::new(
            toml::to_string_pretty(state).context("failed to encode secret store while saving")?,
        );
        atomic_write_0600(&self.credentials_dir, &path, rendered.as_bytes())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EncryptedEnvelopeDoc {
    version: u16,
    cipher: String,
    key_source: String,
    nonce_b64: String,
    ciphertext_b64: String,
}

/// Host-private AES-256-GCM authenticated envelope backend (`secrets.enc`).
pub struct EnvelopeCredentialBackend {
    credentials_dir: PathBuf,
    master_key: Zeroizing<[u8; 32]>,
    key_source: EnvelopeKeySource,
}

impl std::fmt::Debug for EnvelopeCredentialBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnvelopeCredentialBackend")
            .field("credentials_dir", &self.credentials_dir)
            .field("key_source", &self.key_source)
            .finish()
    }
}

impl EnvelopeCredentialBackend {
    /// Construct an envelope backend using an explicit 32-byte key (derived with domain separation).
    pub fn from_raw_key(
        credentials_dir: PathBuf,
        key_material: &[u8],
        key_source: EnvelopeKeySource,
    ) -> Result<Self> {
        validate_safe_absolute_path("Host credential directory", &credentials_dir)?;
        ensure!(
            key_material.len() >= MIN_KEY_MATERIAL_BYTES,
            "envelope key material must be at least {MIN_KEY_MATERIAL_BYTES} bytes"
        );
        let master_key = derive_master_key(key_material);
        Ok(Self {
            credentials_dir,
            master_key,
            key_source,
        })
    }

    /// Load key material from a Host-private `0600` regular file (`O_NOFOLLOW`, never symlinks).
    pub fn from_key_file(
        credentials_dir: PathBuf,
        key_file_path: &Path,
        key_source: EnvelopeKeySource,
    ) -> Result<Self> {
        validate_safe_absolute_path("credential envelope key path", key_file_path)?;
        let raw = Zeroizing::new(read_private_key_file(key_file_path)?);
        Self::from_raw_key(credentials_dir, &raw, key_source)
    }

    pub fn file_path(&self) -> Result<PathBuf> {
        let path = self.credentials_dir.join(SECRET_ENC_FILE_NAME);
        validate_safe_absolute_path("encrypted secret store path", &path)?;
        Ok(path)
    }
}

impl CredentialBackend for EnvelopeCredentialBackend {
    fn report(&self) -> CredentialBackendReport {
        let trust_level = self.key_source.trust_level();
        CredentialBackendReport {
            backend_id: "secrets_enc".to_string(),
            trust_level,
            disclosure: trust_level.disclosure().to_string(),
            encrypted_at_rest: true,
            shared_with_same_uid_session: false,
        }
    }

    fn lock_file_name(&self) -> &'static str {
        "secrets.enc.lock"
    }

    fn read_state(&self) -> Result<CredentialState> {
        let path = self.file_path()?;
        let Some(bytes) = read_regular_file_nofollow(&path, MAX_STORE_FILE_BYTES)? else {
            return Ok(CredentialState::default());
        };
        let doc: EncryptedEnvelopeDoc = serde_json::from_slice(&bytes).with_context(|| {
            format!("failed to parse encrypted secret store {}", path.display())
        })?;
        ensure!(
            doc.version == ENVELOPE_VERSION,
            "unsupported encrypted secret store version {}",
            doc.version
        );
        ensure!(
            doc.cipher == ENVELOPE_CIPHER,
            "unsupported encrypted secret store cipher `{}`",
            doc.cipher
        );
        let nonce_vec = BASE64
            .decode(doc.nonce_b64.as_bytes())
            .context("invalid base64 nonce in encrypted secret store")?;
        let nonce_arr: [u8; 12] = nonce_vec
            .try_into()
            .map_err(|_| anyhow::anyhow!("invalid AES-GCM nonce length in secret store"))?;
        let ciphertext = BASE64
            .decode(doc.ciphertext_b64.as_bytes())
            .context("invalid base64 ciphertext in encrypted secret store")?;
        let key = Key::<Aes256Gcm>::from(*self.master_key);
        let cipher = Aes256Gcm::new(&key);
        let aad = envelope_aad(doc.version, &doc.cipher, &doc.key_source);
        let plaintext = Zeroizing::new(
            cipher
                .decrypt(
                    &Nonce::from(nonce_arr),
                    Payload {
                        msg: &ciphertext,
                        aad: aad.as_bytes(),
                    },
                )
                .map_err(|_| {
                    anyhow::anyhow!("failed to decrypt secret store (wrong key or tampered data)")
                })?,
        );
        let text =
            std::str::from_utf8(&plaintext).context("decrypted secret store is not valid UTF-8")?;
        toml::from_str(text).context("failed to parse decrypted secret store payload")
    }

    fn write_state(&self, state: &CredentialState) -> Result<()> {
        let path = self.file_path()?;
        if state.secrets.is_empty() && state.revoked.is_empty() {
            return remove_file_and_sync_dir(&path, &self.credentials_dir);
        }
        let rendered = Zeroizing::new(
            toml::to_string_pretty(state).context("failed to encode secret store while saving")?,
        );
        let mut nonce_bytes = [0u8; 12];
        rand::rng().fill(&mut nonce_bytes);
        let key = Key::<Aes256Gcm>::from(*self.master_key);
        let cipher = Aes256Gcm::new(&key);
        let key_source = self.key_source.as_str();
        let aad = envelope_aad(ENVELOPE_VERSION, ENVELOPE_CIPHER, key_source);
        let ciphertext = cipher
            .encrypt(
                &Nonce::from(nonce_bytes),
                Payload {
                    msg: rendered.as_bytes(),
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| anyhow::anyhow!("failed to encrypt secret store envelope"))?;
        let doc = EncryptedEnvelopeDoc {
            version: ENVELOPE_VERSION,
            cipher: ENVELOPE_CIPHER.to_string(),
            key_source: key_source.to_string(),
            nonce_b64: BASE64.encode(nonce_bytes),
            ciphertext_b64: BASE64.encode(&ciphertext),
        };
        let encoded = serde_json::to_vec_pretty(&doc)
            .context("failed to serialize encrypted secret envelope")?;
        atomic_write_0600(&self.credentials_dir, &path, &encoded)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SystemdCredsEnvelopeDoc {
    version: u16,
    key_mode: SystemdCredsKeyMode,
    blob_b64: String,
}

/// Hardware/host-sealed credential backend backed by `systemd-creds` (`secrets.cred`).
#[derive(Debug, Clone)]
pub struct SystemdCredsCredentialBackend {
    credentials_dir: PathBuf,
    binary_path: PathBuf,
    key_mode: SystemdCredsKeyMode,
}

impl SystemdCredsCredentialBackend {
    pub fn new(
        credentials_dir: PathBuf,
        binary_path: PathBuf,
        key_mode: SystemdCredsKeyMode,
    ) -> Result<Self> {
        validate_safe_absolute_path("Host credential directory", &credentials_dir)?;
        ensure!(
            !binary_path.as_os_str().is_empty(),
            "systemd-creds executable path must not be empty"
        );
        Ok(Self {
            credentials_dir,
            binary_path,
            key_mode,
        })
    }

    pub fn file_path(&self) -> Result<PathBuf> {
        let path = self.credentials_dir.join(SECRET_CRED_FILE_NAME);
        validate_safe_absolute_path("systemd-creds secret store path", &path)?;
        Ok(path)
    }

    fn run_systemd_creds(&self, args: &[&str], stdin_bytes: &[u8]) -> Result<Vec<u8>> {
        let mut child = Command::new(&self.binary_path)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| {
                format!(
                    "failed to spawn systemd-creds executable `{}`",
                    self.binary_path.display()
                )
            })?;

        let stdout_pipe = child
            .stdout
            .take()
            .context("systemd-creds stdout pipe unavailable")?;
        let stderr_pipe = child
            .stderr
            .take()
            .context("systemd-creds stderr pipe unavailable")?;

        let stdout_handle = std::thread::spawn(move || read_bounded_pipe(stdout_pipe));
        let stderr_handle = std::thread::spawn(move || read_bounded_pipe(stderr_pipe));
        let stdin_handle = child.stdin.take().map(|mut stdin| {
            let payload = Zeroizing::new(stdin_bytes.to_vec());
            std::thread::spawn(move || -> std::io::Result<()> {
                stdin.write_all(&payload)?;
                stdin.flush()
            })
        });

        let deadline = Instant::now() + SYSTEMD_CREDS_TIMEOUT;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(handle) = stdin_handle {
                    let _ = handle.join();
                }
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                bail!(
                    "systemd-creds timed out after {}s",
                    SYSTEMD_CREDS_TIMEOUT.as_secs()
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        };

        let stdin_result = match stdin_handle {
            Some(handle) => Some(
                handle
                    .join()
                    .map_err(|_| anyhow::anyhow!("systemd-creds stdin writer panicked"))?,
            ),
            None => None,
        };

        let stdout = stdout_handle
            .join()
            .map_err(|_| anyhow::anyhow!("systemd-creds stdout reader panicked"))??;
        let _stderr = stderr_handle
            .join()
            .map_err(|_| anyhow::anyhow!("systemd-creds stderr reader panicked"))??;
        ensure!(
            status.success(),
            "systemd-creds exited with status {status}"
        );
        if let Some(Err(err)) = stdin_result {
            return Err(err).context("failed writing full payload to systemd-creds stdin");
        }
        Ok(stdout)
    }
}

impl CredentialBackend for SystemdCredsCredentialBackend {
    fn report(&self) -> CredentialBackendReport {
        if let Ok(path) = self.file_path() {
            match read_regular_file_nofollow(&path, MAX_STORE_FILE_BYTES) {
                Ok(None) => {}
                Ok(Some(bytes)) => {
                    match serde_json::from_slice::<SystemdCredsEnvelopeDoc>(&bytes) {
                        Ok(doc) if doc.version == SYSTEMD_CREDS_DOC_VERSION => {
                            if doc.key_mode == self.key_mode {
                                let trust_level = doc.key_mode.trust_level();
                                return CredentialBackendReport {
                                    backend_id: "systemd_creds".to_string(),
                                    trust_level,
                                    disclosure: doc.key_mode.disclosure().to_string(),
                                    encrypted_at_rest: true,
                                    shared_with_same_uid_session: false,
                                };
                            }
                            let persisted_trust = doc.key_mode.trust_level();
                            return CredentialBackendReport {
                                backend_id: "systemd_creds".to_string(),
                                trust_level: persisted_trust,
                                disclosure: format!(
                                    "Persisted secrets.cred was sealed with --with-key={} rather than configured --with-key={}; reseal secrets.cred before relying on {} protection.",
                                    doc.key_mode.cli_value(),
                                    self.key_mode.cli_value(),
                                    self.key_mode.cli_value()
                                ),
                                encrypted_at_rest: true,
                                shared_with_same_uid_session: false,
                            };
                        }
                        _ => {
                            return CredentialBackendReport {
                            backend_id: "systemd_creds".to_string(),
                            trust_level: CredentialTrustLevel::SessionEnvelope,
                            disclosure: "Existing secrets.cred has an unverified or legacy header; reseal under the configured systemd-creds key mode to verify protection."
                                .to_string(),
                            encrypted_at_rest: true,
                            shared_with_same_uid_session: false,
                        };
                        }
                    }
                }
                Err(_) => {
                    return CredentialBackendReport {
                        backend_id: "systemd_creds".to_string(),
                        trust_level: CredentialTrustLevel::SessionEnvelope,
                        disclosure: "Existing secrets.cred could not be inspected fail-closed; refusing to report hardware_sealed."
                            .to_string(),
                        encrypted_at_rest: true,
                        shared_with_same_uid_session: false,
                    };
                }
            }
        }
        let trust_level = self.key_mode.trust_level();
        CredentialBackendReport {
            backend_id: "systemd_creds".to_string(),
            trust_level,
            disclosure: self.key_mode.disclosure().to_string(),
            encrypted_at_rest: true,
            shared_with_same_uid_session: false,
        }
    }

    fn lock_file_name(&self) -> &'static str {
        "secrets.cred.lock"
    }

    fn read_state(&self) -> Result<CredentialState> {
        let path = self.file_path()?;
        let Some(raw_bytes) = read_regular_file_nofollow(&path, MAX_STORE_FILE_BYTES)? else {
            return Ok(CredentialState::default());
        };
        let doc: SystemdCredsEnvelopeDoc =
            serde_json::from_slice(&raw_bytes).with_context(|| {
                format!(
                    "failed to parse systemd-creds envelope {}; reseal credentials to migrate",
                    path.display()
                )
            })?;
        ensure!(
            doc.version == SYSTEMD_CREDS_DOC_VERSION,
            "unsupported systemd-creds envelope version {}",
            doc.version
        );
        ensure!(
            doc.key_mode == self.key_mode,
            "persisted secrets.cred was sealed with --with-key={} but backend requires --with-key={}; reseal before loading",
            doc.key_mode.cli_value(),
            self.key_mode.cli_value()
        );
        let sealed = BASE64
            .decode(doc.blob_b64.as_bytes())
            .context("invalid base64 payload in systemd-creds secret store")?;
        let cred_name = self.key_mode.credential_name();
        let plaintext = Zeroizing::new(
            self.run_systemd_creds(&["decrypt", "--name", cred_name, "-", "-"], &sealed)?,
        );
        let text = std::str::from_utf8(&plaintext)
            .context("decrypted systemd-creds secret store is not valid UTF-8")?;
        toml::from_str(text).context("failed to parse decrypted systemd-creds payload")
    }

    fn write_state(&self, state: &CredentialState) -> Result<()> {
        let path = self.file_path()?;
        if state.secrets.is_empty() && state.revoked.is_empty() {
            return remove_file_and_sync_dir(&path, &self.credentials_dir);
        }
        let rendered = Zeroizing::new(
            toml::to_string_pretty(state).context("failed to encode secret store while saving")?,
        );
        let with_key = format!("--with-key={}", self.key_mode.cli_value());
        let cred_name = self.key_mode.credential_name();
        let sealed = self.run_systemd_creds(
            &["encrypt", "--name", cred_name, &with_key, "-", "-"],
            rendered.as_bytes(),
        )?;
        ensure!(
            !sealed.is_empty(),
            "systemd-creds encrypt returned an empty credential blob"
        );
        let doc = SystemdCredsEnvelopeDoc {
            version: SYSTEMD_CREDS_DOC_VERSION,
            key_mode: self.key_mode,
            blob_b64: BASE64.encode(&sealed),
        };
        let encoded = serde_json::to_vec_pretty(&doc)
            .context("failed to serialize systemd-creds secret envelope")?;
        atomic_write_0600(&self.credentials_dir, &path, &encoded)
    }
}

/// Select the active [`CredentialBackend`] for `credentials_dir`.
///
/// Honors explicit environment configuration (`ALAN_CREDENTIAL_BACKEND`, `ALAN_CREDENTIAL_KEY_FILE`)
/// and preserves existing encrypted stores (`secrets.cred` / `secrets.enc`) fail-closed without
/// ever defaulting to same-UID shared `org.freedesktop.secrets`.
pub fn select_credential_backend(credentials_dir: &Path) -> Result<Arc<dyn CredentialBackend>> {
    validate_safe_absolute_path("Host credential directory", credentials_dir)?;

    let explicit_backend = std::env::var(ENV_CREDENTIAL_BACKEND)
        .ok()
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty());
    let key_file_env = std::env::var_os(ENV_CREDENTIAL_KEY_FILE)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let systemd_bin = std::env::var_os(ENV_SYSTEMD_CREDS_BIN)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("systemd-creds"));
    let systemd_key_mode = match std::env::var(ENV_SYSTEMD_CREDS_KEY_MODE) {
        Ok(raw) => SystemdCredsKeyMode::parse(&raw)?,
        Err(_) => SystemdCredsKeyMode::Auto,
    };

    if let Some(kind) = explicit_backend.as_deref() {
        return match kind {
            "systemd-creds" | "systemd_creds" => Ok(Arc::new(SystemdCredsCredentialBackend::new(
                credentials_dir.to_path_buf(),
                systemd_bin,
                systemd_key_mode,
            )?)),
            "envelope" | "secrets_enc" => {
                let key_path = key_file_env.ok_or_else(|| {
                    anyhow::anyhow!(
                        "{ENV_CREDENTIAL_BACKEND}={kind} requires {ENV_CREDENTIAL_KEY_FILE} to point to a 0600 key file"
                    )
                })?;
                Ok(Arc::new(EnvelopeCredentialBackend::from_key_file(
                    credentials_dir.to_path_buf(),
                    &key_path,
                    EnvelopeKeySource::SessionKeyFile,
                )?))
            }
            "toml" | "host_toml" => Ok(Arc::new(LocalTomlCredentialBackend::new(
                credentials_dir.to_path_buf(),
            )?)),
            other => bail!(
                "unsupported {ENV_CREDENTIAL_BACKEND} `{other}` (expected `systemd-creds`, `envelope`, or `toml`)"
            ),
        };
    }

    if std::fs::symlink_metadata(credentials_dir.join(SECRET_CRED_FILE_NAME)).is_ok() {
        return Ok(Arc::new(SystemdCredsCredentialBackend::new(
            credentials_dir.to_path_buf(),
            systemd_bin,
            systemd_key_mode,
        )?));
    }
    if std::fs::symlink_metadata(credentials_dir.join(SECRET_ENC_FILE_NAME)).is_ok() {
        let key_path = key_file_env.ok_or_else(|| {
            anyhow::anyhow!(
                "encrypted credential store {} exists, but {ENV_CREDENTIAL_KEY_FILE} is not set",
                credentials_dir.join(SECRET_ENC_FILE_NAME).display()
            )
        })?;
        return Ok(Arc::new(EnvelopeCredentialBackend::from_key_file(
            credentials_dir.to_path_buf(),
            &key_path,
            EnvelopeKeySource::SessionKeyFile,
        )?));
    }
    if let Some(key_path) = key_file_env {
        return Ok(Arc::new(EnvelopeCredentialBackend::from_key_file(
            credentials_dir.to_path_buf(),
            &key_path,
            EnvelopeKeySource::SessionKeyFile,
        )?));
    }

    Ok(Arc::new(LocalTomlCredentialBackend::new(
        credentials_dir.to_path_buf(),
    )?))
}

fn envelope_aad(version: u16, cipher: &str, key_source: &str) -> String {
    format!("{ENVELOPE_AAD_PREFIX}|v{version}|{cipher}|{key_source}")
}

fn derive_master_key(raw: &[u8]) -> Zeroizing<[u8; 32]> {
    let mut hasher = Sha256::new();
    hasher.update(KEY_DERIVATION_DOMAIN);
    hasher.update(raw);
    let digest = hasher.finalize();
    let mut key = Zeroizing::new([0u8; 32]);
    key.copy_from_slice(&digest);
    key
}

fn read_private_key_file(path: &Path) -> Result<Vec<u8>> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = options
        .open(path)
        .with_context(|| format!("failed to open credential key file {}", path.display()))?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file(),
        "credential key path {} is not a regular file",
        path.display()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = meta.permissions().mode() & 0o777;
        ensure!(
            mode & 0o077 == 0,
            "credential key file {} has overly broad permissions ({mode:04o}); expected 0600 or 0400",
            path.display()
        );
    }
    let mut bytes = Vec::new();
    let mut limited = file.take((MAX_KEY_FILE_BYTES + 1) as u64);
    limited.read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= MAX_KEY_FILE_BYTES,
        "credential key file {} exceeds {} byte limit",
        path.display(),
        MAX_KEY_FILE_BYTES
    );
    Ok(bytes)
}

fn read_regular_file_nofollow(path: &Path, max_bytes: usize) -> Result<Option<Vec<u8>>> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(err)
                .with_context(|| format!("failed to read secret store {}", path.display()));
        }
    };
    let meta = file.metadata()?;
    ensure!(
        meta.is_file(),
        "secret store {} is not a regular file",
        path.display()
    );
    let mut bytes = Vec::new();
    let mut limited = file.take((max_bytes + 1) as u64);
    limited.read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= max_bytes,
        "secret store {} exceeds {max_bytes} byte limit",
        path.display()
    );
    Ok(Some(bytes))
}

fn read_bounded_pipe(pipe: impl Read) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut limited = pipe.take((MAX_STORE_FILE_BYTES + 1) as u64);
    limited.read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= MAX_STORE_FILE_BYTES,
        "systemd-creds output exceeds {MAX_STORE_FILE_BYTES} byte limit"
    );
    Ok(bytes)
}

fn remove_file_and_sync_dir(path: &Path, dir: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => {
            if let Ok(handle) = std::fs::File::open(dir) {
                let _ = handle.sync_all();
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err).context("failed to remove secret store"),
    }
    Ok(())
}

fn atomic_write_0600(dir: &Path, path: &Path, bytes: &[u8]) -> Result<()> {
    ensure!(
        bytes.len() <= MAX_STORE_FILE_BYTES,
        "encoded secret store {} ({} bytes) exceeds {} byte limit; existing store left unchanged",
        path.display(),
        bytes.len(),
        MAX_STORE_FILE_BYTES
    );
    if let Ok(meta) = std::fs::symlink_metadata(dir) {
        ensure!(
            meta.file_type().is_dir(),
            "Host credential directory {} is not a real directory",
            dir.display()
        );
    } else {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
        }
        #[cfg(not(unix))]
        {
            std::fs::create_dir_all(dir)?;
        }
    }
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(staged.path(), std::fs::Permissions::from_mode(0o600))?;
    }
    staged.write_all(bytes)?;
    staged.as_file().sync_all()?;
    staged
        .persist(path)
        .context("failed to atomically replace secret store")?;
    std::fs::File::open(dir)?.sync_all()?;
    Ok(())
}

pub(crate) fn validate_safe_absolute_path(label: &str, path: &Path) -> Result<()> {
    if !path.is_absolute() {
        bail!("{label} must be absolute: {}", path.display());
    }
    if path.components().any(|component| {
        matches!(
            component,
            std::path::Component::CurDir | std::path::Component::ParentDir
        )
    }) {
        bail!(
            "{label} must not contain relative components: {}",
            path.display()
        );
    }
    Ok(())
}

#[cfg(test)]
#[path = "credential_backend_tests.rs"]
mod tests;

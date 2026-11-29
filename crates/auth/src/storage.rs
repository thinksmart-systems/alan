use crate::token_data::{ChatgptTokenData, parse_jwt_expiration};
use chrono::{DateTime, Utc};
use rand::Rng;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Component, PathBuf};

const AUTH_STORAGE_FILE_NAME: &str = "auth.json";

/// On-disk `auth.json` schema version written by [`AuthStore`] v2.
pub const AUTH_STORE_VERSION: u32 = 2;

/// Canonical `credential_id` assigned to a legacy v1 single-slot ChatGPT grant
/// during the automatic v1-to-v2 migration.
pub const DEFAULT_CHATGPT_CREDENTIAL_ID: &str = "chatgpt";

/// Canonical `credential_id` assigned to a legacy v1 single-slot Google grant
/// during the automatic v1-to-v2 migration.
pub const DEFAULT_GOOGLE_CREDENTIAL_ID: &str = "google";

/// Refresh an access token this many seconds before its JWT `exp`, so a request is
/// never dispatched with credentials that expire in flight.
pub const ACCESS_TOKEN_REFRESH_WINDOW_SECS: i64 = 5 * 60;

/// Refresh an access token without a readable expiry once it is this old.
const OPAQUE_ACCESS_TOKEN_MAX_AGE_SECS: i64 = 8 * 24 * 60 * 60;

mod migration;

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredChatgptAuth {
    pub tokens: ChatgptTokenData,
    pub account_id: String,
    #[serde(default)]
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_token_expires_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_refresh_at: Option<DateTime<Utc>>,
}

pub(crate) fn is_issued_client_id(client_id: &str) -> bool {
    let trimmed = client_id.trim();
    !trimmed.is_empty() && trimmed != crate::chatgpt::DYNAMIC_CLIENT_ID
}

impl StoredChatgptAuth {
    /// Whether this credential carries a real OAuth `client_id` issued by SIWC
    /// (excluding empty values and the pre-registration placeholder).
    pub fn has_issued_client_id(&self) -> bool {
        is_issued_client_id(&self.client_id)
    }

    pub fn from_tokens(
        tokens: ChatgptTokenData,
        client_id: String,
        scopes: Vec<String>,
    ) -> io::Result<Self> {
        let client_id = client_id.trim().to_string();
        if !is_issued_client_id(&client_id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "ChatGPT auth requires an issued OAuth client_id",
            ));
        }
        let account_id = tokens
            .id_token
            .effective_account_id()
            .map(ToString::to_string)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "ChatGPT id token did not include a subject or account identity",
                )
            })?;

        Ok(Self {
            email: tokens.id_token.email.clone(),
            plan_type: tokens.id_token.plan_type.clone(),
            user_id: tokens.id_token.user_id.clone(),
            access_token_expires_at: parse_jwt_expiration(&tokens.access_token).ok().flatten(),
            tokens,
            account_id,
            client_id,
            scopes,
            last_refresh_at: Some(Utc::now()),
        })
    }

    /// Effective access-token expiry from stored metadata and the JWT `exp` claim.
    pub fn effective_access_token_expires_at(&self) -> Option<DateTime<Utc>> {
        let jwt_exp = parse_jwt_expiration(&self.tokens.access_token)
            .ok()
            .flatten();
        match (self.access_token_expires_at, jwt_exp) {
            (Some(stored), Some(claim)) => Some(stored.min(claim)),
            (stored, claim) => stored.or(claim),
        }
    }

    pub fn is_access_token_expired(&self, now: DateTime<Utc>) -> bool {
        self.effective_access_token_expires_at()
            .is_some_and(|exp| exp <= now)
    }

    /// Whether a request at `now` must refresh before dispatch: the access token is
    /// expired or expires within [`ACCESS_TOKEN_REFRESH_WINDOW_SECS`]. An opaque token
    /// without a JWT `exp` falls back to the age of the last refresh.
    pub fn should_refresh(&self, now: DateTime<Utc>) -> bool {
        match self.effective_access_token_expires_at() {
            Some(exp) => exp <= now + chrono::Duration::seconds(ACCESS_TOKEN_REFRESH_WINDOW_SECS),
            None => self.last_refresh_at.is_some_and(|refreshed| {
                refreshed + chrono::Duration::seconds(OPAQUE_ACCESS_TOKEN_MAX_AGE_SECS) <= now
            }),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredGoogleAuth {
    pub refresh_token: String,
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_refresh_at: Option<DateTime<Utc>>,
}

/// Debug output for a stored Google grant never includes token or client-secret bytes.
impl fmt::Debug for StoredGoogleAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredGoogleAuth")
            .field("refresh_token", &"[REDACTED]")
            .field("access_token", &"[REDACTED]")
            .field("expires_at", &self.expires_at)
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field("token_uri", &self.token_uri)
            .field("email", &self.email)
            .field("last_refresh_at", &self.last_refresh_at)
            .finish()
    }
}

impl StoredGoogleAuth {
    /// Whether a request at `now` must refresh before dispatch: the access token is
    /// expired or expires within [`ACCESS_TOKEN_REFRESH_WINDOW_SECS`], or lacks an expiry.
    pub fn should_refresh(&self, now: DateTime<Utc>) -> bool {
        match self.expires_at {
            Some(exp) => exp <= now + chrono::Duration::seconds(ACCESS_TOKEN_REFRESH_WINDOW_SECS),
            None => true,
        }
    }
}

/// Host-owned managed auth state.
///
/// Version 2 indexes OAuth grants by opaque `credential_id` so one Host can hold
/// several ChatGPT or Google accounts without overwriting the active login.
/// Deserializing a legacy v1 `auth.json` (singleton `chatgpt`/`google` slots)
/// migrates its entries into the maps under the canonical
/// [`DEFAULT_CHATGPT_CREDENTIAL_ID`] / [`DEFAULT_GOOGLE_CREDENTIAL_ID`] keys; the
/// next write persists `version = 2` and the credential-indexed shape only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "AuthStoreWire")]
pub struct AuthStore {
    #[serde(default)]
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ext_agent_host_id: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub chatgpt_accounts: BTreeMap<String, StoredChatgptAuth>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub google_accounts: BTreeMap<String, StoredGoogleAuth>,
}

impl Default for AuthStore {
    fn default() -> Self {
        Self {
            version: AUTH_STORE_VERSION,
            ext_agent_host_id: None,
            chatgpt_accounts: BTreeMap::new(),
            google_accounts: BTreeMap::new(),
        }
    }
}

impl AuthStore {
    /// ChatGPT grant stored under `credential_id`, without any fallback.
    pub fn chatgpt_for(&self, credential_id: &str) -> Option<&StoredChatgptAuth> {
        self.chatgpt_accounts.get(credential_id)
    }

    /// Google grant stored under `credential_id`, without any fallback.
    pub fn google_for(&self, credential_id: &str) -> Option<&StoredGoogleAuth> {
        self.google_accounts.get(credential_id)
    }

    /// ChatGPT grant migrated from the legacy v1 singleton slot.
    pub fn default_chatgpt(&self) -> Option<&StoredChatgptAuth> {
        self.chatgpt_for(DEFAULT_CHATGPT_CREDENTIAL_ID)
    }

    /// Google grant migrated from the legacy v1 singleton slot.
    pub fn default_google(&self) -> Option<&StoredGoogleAuth> {
        self.google_for(DEFAULT_GOOGLE_CREDENTIAL_ID)
    }

    pub fn default_chatgpt_mut(&mut self) -> Option<&mut StoredChatgptAuth> {
        self.chatgpt_accounts.get_mut(DEFAULT_CHATGPT_CREDENTIAL_ID)
    }

    /// Whether any ChatGPT credential is stored, regardless of `credential_id`.
    pub fn has_chatgpt(&self) -> bool {
        !self.chatgpt_accounts.is_empty()
    }

    /// Whether any Google credential is stored, regardless of `credential_id`.
    pub fn has_google(&self) -> bool {
        !self.google_accounts.is_empty()
    }

    /// Insert or replace the ChatGPT grant indexed by `credential_id`.
    pub fn upsert_chatgpt(
        &mut self,
        credential_id: impl Into<String>,
        auth: StoredChatgptAuth,
    ) -> Option<StoredChatgptAuth> {
        self.chatgpt_accounts.insert(credential_id.into(), auth)
    }

    /// Insert or replace the Google grant indexed by `credential_id`.
    pub fn upsert_google(
        &mut self,
        credential_id: impl Into<String>,
        auth: StoredGoogleAuth,
    ) -> Option<StoredGoogleAuth> {
        self.google_accounts.insert(credential_id.into(), auth)
    }

    /// Remove one ChatGPT grant by `credential_id`, leaving other accounts intact.
    pub fn remove_chatgpt(&mut self, credential_id: &str) -> Option<StoredChatgptAuth> {
        self.chatgpt_accounts.remove(credential_id)
    }

    /// Remove one Google grant by `credential_id`, leaving other accounts intact.
    pub fn remove_google(&mut self, credential_id: &str) -> Option<StoredGoogleAuth> {
        self.google_accounts.remove(credential_id)
    }

    /// Builder form of [`Self::upsert_chatgpt`] for fixtures and one-shot construction.
    pub fn with_chatgpt(
        mut self,
        credential_id: impl Into<String>,
        auth: StoredChatgptAuth,
    ) -> Self {
        self.upsert_chatgpt(credential_id, auth);
        self
    }

    /// Builder form of [`Self::upsert_google`] for fixtures and one-shot construction.
    pub fn with_google(mut self, credential_id: impl Into<String>, auth: StoredGoogleAuth) -> Self {
        self.upsert_google(credential_id, auth);
        self
    }

    /// Builder form for assigning the persistent installation host identifier.
    pub fn with_host_id(mut self, host_id: impl Into<String>) -> Self {
        self.ext_agent_host_id = Some(host_id.into());
        self
    }
}

/// Raw on-disk shape accepting both the v2 credential-indexed maps and the
/// legacy v1 singleton `chatgpt`/`google` slots.
#[derive(Deserialize)]
struct AuthStoreWire {
    #[serde(default, rename = "version")]
    _version: u32,
    #[serde(default)]
    ext_agent_host_id: Option<String>,
    #[serde(default)]
    chatgpt: Option<StoredChatgptAuth>,
    #[serde(default)]
    google: Option<StoredGoogleAuth>,
    #[serde(default)]
    chatgpt_accounts: BTreeMap<String, StoredChatgptAuth>,
    #[serde(default)]
    google_accounts: BTreeMap<String, StoredGoogleAuth>,
}

impl TryFrom<AuthStoreWire> for AuthStore {
    type Error = &'static str;

    fn try_from(wire: AuthStoreWire) -> Result<Self, Self::Error> {
        if wire._version > AUTH_STORE_VERSION {
            return Err("unsupported managed auth schema version");
        }
        let mut chatgpt_accounts = wire.chatgpt_accounts;
        if let Some(legacy) = wire.chatgpt {
            chatgpt_accounts
                .entry(DEFAULT_CHATGPT_CREDENTIAL_ID.to_string())
                .or_insert(legacy);
        }
        // Pre-SIWC ChatGPT grants (missing an issued `client_id`) are treated as
        // logged out while Google credentials and `ext_agent_host_id` stay intact.
        chatgpt_accounts.retain(|_, auth| auth.has_issued_client_id());
        let mut google_accounts = wire.google_accounts;
        if let Some(legacy) = wire.google {
            google_accounts
                .entry(DEFAULT_GOOGLE_CREDENTIAL_ID.to_string())
                .or_insert(legacy);
        }
        Ok(Self {
            version: AUTH_STORE_VERSION,
            ext_agent_host_id: wire.ext_agent_host_id,
            chatgpt_accounts,
            google_accounts,
        })
    }
}

#[derive(Debug, Clone)]
pub struct AuthStorage {
    root_dir: PathBuf,
}

impl AuthStorage {
    pub fn new(path: PathBuf) -> io::Result<Self> {
        Ok(Self {
            root_dir: normalize_auth_storage_root_dir(path)?,
        })
    }

    pub fn path(&self) -> io::Result<PathBuf> {
        self.resolve_path()
    }

    pub fn load(&self) -> io::Result<AuthStore> {
        let path = self.resolve_path()?;
        match fs::read_to_string(&path) {
            Ok(raw) => serde_json::from_str(&raw).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(AuthStore::default()),
            Err(error) => Err(error),
        }
    }

    /// Return the persistent installation-level `ext_agent_host_id` (`urn:uuid:<uuid>`),
    /// generating and saving one atomically if absent.
    pub fn ensure_ext_agent_host_id(&self) -> io::Result<String> {
        let _guard = self.lock("auth.json.lock")?;
        let mut store = self.load()?;
        if let Some(existing) = store
            .ext_agent_host_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            return Ok(existing.to_string());
        }
        let generated = new_ext_agent_host_id();
        store.version = AUTH_STORE_VERSION;
        store.ext_agent_host_id = Some(generated.clone());
        self.save_locked(&store)?;
        Ok(generated)
    }

    pub(crate) fn lock(&self, name: &str) -> io::Result<fs::File> {
        let root = self.resolve_root_dir()?;
        fs::create_dir_all(&root)?;
        let mut options = fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let lock = options.open(root.join(name))?;
        if !lock.metadata()?.is_file() {
            return Err(io::Error::other("auth lock is not a regular file"));
        }
        lock.lock()?;
        Ok(lock)
    }

    pub(crate) fn save_if_unchanged(
        &self,
        expected: &AuthStore,
        store: &AuthStore,
    ) -> io::Result<()> {
        let _guard = self.lock("auth.json.lock")?;
        if self.load()? != *expected {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "auth state changed during refresh",
            ));
        }
        self.save_locked(store)
    }

    pub fn save(&self, store: &AuthStore) -> io::Result<()> {
        let _guard = self.lock("auth.json.lock")?;
        self.save_locked(store)
    }

    /// Atomically load, mutate, and persist the auth store under `auth.json.lock`.
    pub fn update(&self, mutate: impl FnOnce(&mut AuthStore)) -> io::Result<AuthStore> {
        let _guard = self.lock("auth.json.lock")?;
        let mut store = self.load()?;
        store.version = AUTH_STORE_VERSION;
        mutate(&mut store);
        self.save_locked(&store)?;
        Ok(store)
    }

    /// Read one ChatGPT grant by `credential_id`.
    pub fn chatgpt_auth(&self, credential_id: &str) -> io::Result<Option<StoredChatgptAuth>> {
        Ok(self.load()?.chatgpt_accounts.get(credential_id).cloned())
    }

    /// Read the ChatGPT grant migrated from the legacy v1 singleton slot.
    pub fn default_chatgpt_auth(&self) -> io::Result<Option<StoredChatgptAuth>> {
        Ok(self.load()?.default_chatgpt().cloned())
    }

    /// Read one Google grant by `credential_id`.
    pub fn google_auth(&self, credential_id: &str) -> io::Result<Option<StoredGoogleAuth>> {
        Ok(self.load()?.google_accounts.get(credential_id).cloned())
    }

    /// Read the Google grant migrated from the legacy v1 singleton slot.
    pub fn default_google_auth(&self) -> io::Result<Option<StoredGoogleAuth>> {
        Ok(self.load()?.default_google().cloned())
    }

    /// Insert or replace one ChatGPT grant without touching other accounts.
    pub fn upsert_chatgpt_auth(
        &self,
        credential_id: impl Into<String>,
        auth: StoredChatgptAuth,
    ) -> io::Result<()> {
        let credential_id = credential_id.into();
        self.update(move |store| {
            store.upsert_chatgpt(credential_id, auth);
        })?;
        Ok(())
    }

    /// Insert or replace one Google grant without touching other accounts.
    pub fn upsert_google_auth(
        &self,
        credential_id: impl Into<String>,
        auth: StoredGoogleAuth,
    ) -> io::Result<()> {
        let credential_id = credential_id.into();
        self.update(move |store| {
            store.upsert_google(credential_id, auth);
        })?;
        Ok(())
    }

    /// Remove one ChatGPT grant by `credential_id`; returns whether it existed.
    pub fn remove_chatgpt_auth(&self, credential_id: &str) -> io::Result<bool> {
        self.update_if("auth.json.lock", |store| {
            store.remove_chatgpt(credential_id).is_some()
        })
    }

    /// Remove one Google grant by `credential_id`; returns whether it existed.
    pub fn remove_google_auth(&self, credential_id: &str) -> io::Result<bool> {
        self.update_if("auth.json.lock", |store| {
            store.remove_google(credential_id).is_some()
        })
    }

    /// Remove every managed ChatGPT credential.
    pub fn clear_chatgpt(&self) -> io::Result<()> {
        self.update(|store| store.chatgpt_accounts.clear())?;
        Ok(())
    }

    /// Remove every managed Google credential.
    pub fn clear_google(&self) -> io::Result<()> {
        self.update(|store| store.google_accounts.clear())?;
        Ok(())
    }

    /// Apply `mutate` under the store lock and persist only when it reports a change.
    fn update_if(
        &self,
        lock_name: &str,
        mutate: impl FnOnce(&mut AuthStore) -> bool,
    ) -> io::Result<bool> {
        let _guard = self.lock(lock_name)?;
        let mut store = self.load()?;
        let changed = mutate(&mut store);
        if changed {
            store.version = AUTH_STORE_VERSION;
            self.save_locked(&store)?;
        }
        Ok(changed)
    }

    fn save_locked(&self, store: &AuthStore) -> io::Result<()> {
        let root_dir = self.resolve_root_dir()?;
        fs::create_dir_all(&root_dir)?;
        let root_dir = fs::canonicalize(&root_dir)?;
        let path = root_dir.join(AUTH_STORAGE_FILE_NAME);
        ensure_path_within_root(&path, &root_dir)?;

        let mut persisted = store.clone();
        persisted.version = AUTH_STORE_VERSION;
        let raw = serde_json::to_vec_pretty(&persisted).map_err(io::Error::other)?;
        let mut staged = tempfile::NamedTempFile::new_in(&root_dir)?;
        staged.write_all(&raw)?;
        staged.write_all(b"\n")?;
        staged.as_file().sync_all()?;
        staged.persist(&path).map_err(|error| error.error)?;
        fs::File::open(&root_dir)?.sync_all()?;

        Ok(())
    }

    fn resolve_path(&self) -> io::Result<PathBuf> {
        let root_dir = self.resolve_root_dir()?;
        let path = root_dir.join(AUTH_STORAGE_FILE_NAME);
        ensure_path_within_root(&path, &root_dir)?;
        Ok(path)
    }

    fn resolve_root_dir(&self) -> io::Result<PathBuf> {
        match fs::canonicalize(&self.root_dir) {
            Ok(path) => Ok(path),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(self.root_dir.clone()),
            Err(error) => Err(error),
        }
    }
}

fn new_ext_agent_host_id() -> String {
    let mut bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "urn:uuid:{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15],
    )
}

fn normalize_auth_storage_root_dir(path: PathBuf) -> io::Result<PathBuf> {
    if path.file_name() != Some(OsStr::new(AUTH_STORAGE_FILE_NAME)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "ChatGPT auth storage path must end with auth.json",
        ));
    }

    let root_dir = path.parent().map(PathBuf::from).unwrap_or_default();

    if root_dir
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "ChatGPT auth storage path cannot contain parent directory traversal",
        ));
    }

    let root_dir = if root_dir.is_absolute() {
        root_dir
    } else {
        std::env::current_dir()?.join(root_dir)
    };

    Ok(root_dir)
}

fn ensure_path_within_root(path: &std::path::Path, root_dir: &std::path::Path) -> io::Result<()> {
    if path.starts_with(root_dir) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "ChatGPT auth storage path escaped the configured storage root",
        ))
    }
}

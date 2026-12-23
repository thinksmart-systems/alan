use alan_agent_engine::{Config, LlmProvider};
use anyhow::Context;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

const CONNECTIONS_VERSION: u32 = 1;
const CHATGPT_AUTH_BACKEND: &str = "host_managed_auth";
const SECRET_STORE_BACKEND: &str = "host_credential_store";
const AMBIENT_BACKEND: &str = "ambient";

/// Host-selected System Store backing for Connection Service metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionStoreBindings {
    pub metadata_path: PathBuf,
}

impl ConnectionStoreBindings {
    pub fn new(metadata_path: PathBuf) -> anyhow::Result<Self> {
        validate_safe_absolute_path("connection metadata path", &metadata_path)?;
        Ok(Self { metadata_path })
    }

    /// Canonical directory containing the Connection Service's durable metadata.
    pub fn directory(&self) -> anyhow::Result<PathBuf> {
        let store = crate::connection::store::ConnectionStore::root_for(&self.metadata_path)?;
        Ok(store.root().to_path_buf())
    }

    /// Select the current Connection metadata sources without modifying the store.
    pub fn inspect(&self) -> anyhow::Result<crate::ConnectionStoreInspection> {
        crate::ConnectionStoreInspection::open(&self.metadata_path)
    }

    /// Read the role document under the Connection Store metadata lock.
    pub fn read_roles(&self) -> anyhow::Result<crate::RolesFile> {
        let store = crate::connection::store::ConnectionStore::root_for(&self.metadata_path)?;
        read_with_metadata_lock(&self.metadata_path, || store.read_roles())
    }

    /// Edit one role under the same lock used for account and default updates.
    pub fn set_role(&self, name: &str, target: Option<crate::RoleTarget>) -> anyhow::Result<()> {
        let store = crate::connection::store::ConnectionStore::root_for(&self.metadata_path)?;
        let _lock = lock_metadata(&self.metadata_path)?;
        let mut roles = store.read_roles()?;
        roles.set(name, target)?;
        store.write_roles(&roles)
    }

    /// Remove an account after deleting its unshared Host credential.
    /// A failed deletion leaves the directory metadata available for retry.
    pub fn remove_account(
        &self,
        id: &str,
        delete_credential: impl FnOnce(&str, &ConnectionCredential) -> anyhow::Result<()>,
    ) -> anyhow::Result<bool> {
        let store = crate::connection::store::ConnectionStore::root_for(&self.metadata_path)?;
        let _lock = lock_metadata(&self.metadata_path)?;
        let previous = store.load_aggregate_locked()?;
        let mut next = previous.clone();
        let account = next
            .profiles
            .remove(id)
            .with_context(|| format!("Unknown account `{id}`"))?;
        if next.default_profile.as_deref() == Some(id) {
            next.default_profile = None;
        }
        let mut removed_credential = false;
        if let Some(credential_id) = account.credential_id.as_deref()
            && !next
                .profiles
                .values()
                .any(|profile| profile.credential_id.as_deref() == Some(credential_id))
        {
            let credential = next
                .credentials
                .remove(credential_id)
                .context("account credential metadata is missing")?;
            delete_credential(credential_id, &credential)?;
            removed_credential = true;
        }
        store.save_aggregate(&next, &previous, false)?;
        Ok(removed_credential)
    }

    /// Edit durable pool affinity as one locked read-modify-write.
    pub fn edit_affinity(&self, edit: impl FnOnce(&mut crate::AffinityDoc)) -> anyhow::Result<()> {
        crate::connection::store::ConnectionStore::root_for(&self.metadata_path)?
            .edit_affinity(edit)
    }

    /// Clear the specified accounts' durable cooldowns without opening a live registry.
    pub fn clear_runtime_cooldowns(&self, accounts: &[String]) -> anyhow::Result<Vec<String>> {
        crate::connection::store::ConnectionStore::root_for(&self.metadata_path)?
            .clear_runtime_cooldowns(accounts)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialKind {
    ManagedOauth,
    SecretString,
    AmbientCloudAuth,
}

impl CredentialKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ManagedOauth => "managed_oauth",
            Self::SecretString => "secret_string",
            Self::AmbientCloudAuth => "ambient_cloud_auth",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ConnectionCredential {
    pub kind: CredentialKind,
    pub provider_family: LlmProvider,
    pub label: String,
    pub backend: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ConnectionProfile {
    pub provider: LlmProvider,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
    #[serde(default = "default_profile_timestamp")]
    pub created_at: DateTime<Utc>,
    #[serde(default = "default_profile_timestamp")]
    pub updated_at: DateTime<Utc>,
    #[serde(default = "default_profile_source")]
    pub source: String,
    #[serde(default)]
    pub settings: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ConnectionsFile {
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_profile: Option<String>,
    #[serde(default)]
    pub credentials: BTreeMap<String, ConnectionCredential>,
    #[serde(default)]
    pub profiles: BTreeMap<String, ConnectionProfile>,
}

impl Default for ConnectionsFile {
    fn default() -> Self {
        Self {
            version: CONNECTIONS_VERSION,
            default_profile: None,
            credentials: BTreeMap::new(),
            profiles: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedConnectionProfile {
    pub profile_id: String,
    pub provider: LlmProvider,
    pub credential_id: Option<String>,
    pub credential_kind: CredentialKind,
    pub settings: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProviderDescriptor {
    pub provider_id: LlmProvider,
    pub display_name: &'static str,
    /// Whether this provider is part of Alan's official first-party built-in set.
    pub first_party: bool,
    pub credential_kind: CredentialKind,
    /// Whether profiles for this provider may omit a credential (for example
    /// Vertex AI using ambient ADC instead of Express Mode).
    pub credential_optional: bool,
    pub supports_browser_login: bool,
    pub supports_device_login: bool,
    pub supports_secret_entry: bool,
    pub supports_logout: bool,
    pub supports_test: bool,
    pub required_settings: &'static [&'static str],
    pub optional_settings: &'static [&'static str],
    pub default_settings: &'static [(&'static str, &'static str)],
}

pub(crate) fn lock_metadata(path: &Path) -> anyhow::Result<std::fs::File> {
    validate_safe_absolute_path("connection metadata path", path)?;
    std::fs::create_dir_all(
        path.parent()
            .context("connection metadata path has no parent")?,
    )?;
    let lock = open_metadata_lock(path, true).context("open Connection Store lock")?;
    lock.lock().context("lock Connection Store metadata")?;
    Ok(lock)
}

pub(crate) fn read_with_metadata_lock<T>(
    path: &Path,
    read: impl Fn() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    validate_safe_absolute_path("connection metadata path", path)?;
    if let Some(_lock) = lock_existing_metadata_shared(path)? {
        return read();
    }

    // The first writer creates the lock before changing metadata and leaves it in place.
    let result = read();
    if let Some(_lock) = lock_existing_metadata_shared(path)? {
        return read();
    }
    result
}

fn lock_existing_metadata_shared(path: &Path) -> anyhow::Result<Option<std::fs::File>> {
    let lock = match open_metadata_lock(path, false) {
        Ok(lock) => lock,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).context("open Connection Store lock"),
    };
    lock.lock_shared()
        .context("lock Connection Store metadata for reading")?;
    Ok(Some(lock))
}

fn open_metadata_lock(path: &Path, create: bool) -> std::io::Result<std::fs::File> {
    let mut lock_path = path.as_os_str().to_owned();
    lock_path.push(".lock");
    let mut options = std::fs::OpenOptions::new();
    options
        .read(true)
        .write(create)
        .create(create)
        .truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let lock = options.open(PathBuf::from(lock_path))?;
    if !lock.metadata()?.is_file() {
        return Err(std::io::Error::other(
            "Connection Store lock is not a regular file",
        ));
    }
    Ok(lock)
}

impl ConnectionsFile {
    /// Stable content fingerprint for optimistic metadata replacement.
    pub fn fingerprint(&self) -> anyhow::Result<String> {
        Ok(hex::encode(Sha256::digest(serde_json::to_vec(self)?)))
    }

    pub fn load_from_path(path: &Path) -> anyhow::Result<(Self, Option<PathBuf>)> {
        let connections = read_with_metadata_lock(path, || Self::load_locked(path))?;
        Ok((connections, Some(path.to_path_buf())))
    }

    fn load_locked(path: &Path) -> anyhow::Result<Self> {
        let store = crate::connection::store::ConnectionStore::root_for(path)?;
        if store.is_initialized() {
            store.load_aggregate_locked()
        } else {
            Ok(Self::read_legacy(path)?.unwrap_or_default())
        }
    }

    pub(crate) fn read_legacy(path: &Path) -> anyhow::Result<Option<Self>> {
        let content = match std::fs::read_to_string(path) {
            Ok(content) => content,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).context("read legacy Connection metadata"),
        };
        let mut document: toml::Value =
            toml::from_str(&content).context("parse legacy Connection metadata")?;
        let retired_default = document
            .get("default_profile")
            .and_then(toml::Value::as_str)
            .and_then(|id| document.get("profiles")?.get(id)?.get("provider")?.as_str())
            == Some("magpie");
        for (table, field) in [("profiles", "provider"), ("credentials", "provider_family")] {
            if let Some(entries) = document.get_mut(table).and_then(toml::Value::as_table_mut) {
                entries.retain(|id, entry| {
                    let supported =
                        entry.get(field).and_then(toml::Value::as_str) != Some("magpie");
                    if !supported {
                        tracing::warn!(%id, "skipping retired magpie Connection metadata");
                    }
                    supported
                });
            }
        }
        if retired_default && let Some(table) = document.as_table_mut() {
            table.remove("default_profile");
        }
        let parsed: Self = document
            .try_into()
            .context("parse legacy Connection profiles")?;
        anyhow::ensure!(
            parsed.version == CONNECTIONS_VERSION,
            "unsupported connections file version {}",
            parsed.version
        );
        Ok(Some(parsed))
    }

    pub fn save_to_path(&self, path: &Path) -> anyhow::Result<()> {
        let _lock = lock_metadata(path)?;
        self.save_locked(path)
    }

    /// Atomically reject a stale snapshot or publish its replacement under the store lock.
    pub fn save_if_unchanged(&self, path: &Path, expected: &Self) -> anyhow::Result<()> {
        let _lock = lock_metadata(path)?;
        anyhow::ensure!(
            Self::load_locked(path)? == *expected,
            "connection metadata changed; reload before retrying"
        );
        self.save_locked(path)
    }

    pub(crate) fn save_directory_if_unchanged(
        &self,
        path: &Path,
        expected: &Self,
        set_default: bool,
    ) -> anyhow::Result<()> {
        let _lock = lock_metadata(path)?;
        let store = crate::connection::store::ConnectionStore::root_for(path)?;
        let current = store.load_aggregate_locked()?;
        anyhow::ensure!(
            current == *expected,
            "connection metadata changed; reload before retrying"
        );
        store.save_aggregate(self, &current, set_default)
    }

    fn save_locked(&self, path: &Path) -> anyhow::Result<()> {
        validate_safe_absolute_path("connection metadata path", path)?;
        if self.version != CONNECTIONS_VERSION {
            anyhow::bail!("unsupported connections file version {}", self.version);
        }
        crate::connection::store::validate_keys(self)?;
        for profile in self.profiles.values() {
            if let Some(url) = profile.settings.get("base_url") {
                alan_llmfs::validate_base_url(url)?;
            }
        }
        let store = crate::connection::store::ConnectionStore::root_for(path)?;
        if store.is_initialized() {
            let current = store.load_aggregate_locked()?;
            return store.save_aggregate(
                self,
                &current,
                self.default_profile != current.default_profile,
            );
        }
        let rendered = toml::to_string_pretty(self)
            .context("failed to encode connections.toml while saving")?;
        let parent = path
            .parent()
            .context("connection metadata path has no parent")?;
        std::fs::create_dir_all(parent).with_context(|| {
            format!(
                "failed to create connection metadata directory {}",
                parent.display()
            )
        })?;
        let mut staged = tempfile::NamedTempFile::new_in(parent)?;
        staged.write_all(rendered.as_bytes())?;
        staged.as_file().sync_all()?;
        staged
            .persist(path)
            .with_context(|| format!("failed to replace connections file {}", path.display()))?;
        std::fs::File::open(parent)?.sync_all()?;
        Ok(())
    }

    pub fn profile_descriptor(provider: LlmProvider) -> &'static ProviderDescriptor {
        match provider {
            LlmProvider::OpenAiResponses => &PROVIDER_CATALOG[0],
            LlmProvider::Chatgpt => &PROVIDER_CATALOG[1],
            LlmProvider::GoogleGeminiGenerateContent => &PROVIDER_CATALOG[2],
            LlmProvider::OpenRouter => &PROVIDER_CATALOG[3],
            LlmProvider::TypesafeEvaluation => &PROVIDER_CATALOG[4],
            LlmProvider::OpenAiChatCompletions => &PROVIDER_CATALOG[5],
            LlmProvider::OpenAiChatCompletionsCompatible => &PROVIDER_CATALOG[6],
            LlmProvider::AnthropicMessages => &PROVIDER_CATALOG[7],
        }
    }

    pub fn resolve_profile(
        &self,
        profile_id: Option<&str>,
    ) -> anyhow::Result<ResolvedConnectionProfile> {
        let selected_profile_id = profile_id
            .map(|value| {
                sanitize_identifier(value)
                    .ok_or_else(|| anyhow::anyhow!("invalid profile id `{value}`"))
            })
            .transpose()?
            .or_else(|| self.default_profile.clone())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "No connection profile selected. Set connection_profile in agent.toml or a default Connection."
                )
            })?;
        let profile = self
            .profiles
            .get(&selected_profile_id)
            .ok_or_else(|| anyhow::anyhow!("Unknown connection profile `{selected_profile_id}`"))?;
        let descriptor = provider_descriptor(profile.provider).ok_or_else(|| {
            anyhow::anyhow!(
                "Provider `{}` is retired or unknown",
                profile.provider.as_str()
            )
        })?;
        let normalized = normalize_profile_settings(profile.provider, &profile.settings);
        validate_profile_settings(profile.provider, &normalized)?;

        let credential_kind = if let Some(credential_id) = profile.credential_id.as_deref() {
            let credential = self.credentials.get(credential_id).ok_or_else(|| {
                anyhow::anyhow!(
                    "Profile `{selected_profile_id}` references unknown credential `{credential_id}`"
                )
            })?;
            if credential.provider_family != profile.provider {
                anyhow::bail!(
                    "Profile `{selected_profile_id}` uses provider `{}` but credential `{credential_id}` is bound to `{}`",
                    profile.provider.as_str(),
                    credential.provider_family.as_str(),
                );
            }
            let vertex_express_secret = profile.provider
                == LlmProvider::GoogleGeminiGenerateContent
                && credential.kind == CredentialKind::SecretString;
            let opencode_managed_oauth = profile.provider
                == LlmProvider::OpenAiChatCompletionsCompatible
                && credential.kind == CredentialKind::ManagedOauth
                && matches!(
                    normalized.get("preset").map(String::as_str),
                    Some("opencode_go" | "opencode_zen")
                );
            if credential.kind != descriptor.credential_kind
                && !vertex_express_secret
                && !opencode_managed_oauth
            {
                anyhow::bail!(
                    "Profile `{selected_profile_id}` uses credential kind `{}` but provider `{}` requires `{}`",
                    credential.kind.as_str(),
                    profile.provider.as_str(),
                    descriptor.credential_kind.as_str(),
                );
            }
            credential.kind
        } else if crate::connection::provider_packages::profile_allows_no_auth(
            profile.provider,
            &normalized,
        ) {
            descriptor.credential_kind
        } else {
            if !descriptor.credential_optional
                && descriptor.credential_kind != CredentialKind::AmbientCloudAuth
            {
                anyhow::bail!(
                    "Profile `{selected_profile_id}` requires a credential for provider `{}`",
                    profile.provider.as_str()
                );
            }
            if profile.provider == LlmProvider::GoogleGeminiGenerateContent
                && normalized
                    .get("project_id")
                    .map(|value| value.trim())
                    .unwrap_or_default()
                    .is_empty()
            {
                anyhow::bail!(
                    "Profile `{selected_profile_id}` uses Vertex AI ADC and requires setting `project_id` (or attach a Vertex Express API key credential)"
                );
            }
            descriptor.credential_kind
        };

        Ok(ResolvedConnectionProfile {
            profile_id: selected_profile_id,
            provider: profile.provider,
            credential_id: profile.credential_id.clone(),
            credential_kind,
            settings: normalized,
        })
    }

    pub fn apply_profile_metadata_to_config(
        &self,
        profile_id: Option<&str>,
        config: &mut Config,
    ) -> anyhow::Result<ResolvedConnectionProfile> {
        let resolved = self.resolve_profile(profile_id)?;
        apply_resolved_profile_metadata_to_config(&resolved, config);
        Ok(resolved)
    }
}

/// Look up a provider's descriptor; retired providers have none.
fn provider_descriptor(provider: LlmProvider) -> Option<&'static ProviderDescriptor> {
    provider_catalog()
        .iter()
        .find(|descriptor| descriptor.provider_id == provider)
}

/// Official first-party built-in providers shown in connection wizards and defaults:
/// OpenAI (Responses + ChatGPT/Codex), Google Cloud Vertex AI, and OpenRouter.
pub fn first_party_provider_catalog() -> &'static [ProviderDescriptor] {
    static FIRST_PARTY: std::sync::OnceLock<Vec<ProviderDescriptor>> = std::sync::OnceLock::new();
    FIRST_PARTY
        .get_or_init(|| {
            provider_catalog()
                .iter()
                .filter(|descriptor| descriptor.first_party)
                .cloned()
                .collect()
        })
        .as_slice()
}

const CHATGPT_REQUIRED: &[&str] = &["base_url", "model"];
const CHATGPT_OPTIONAL: &[&str] = &["account_id"];
const CHATGPT_DEFAULTS: &[(&str, &str)] = &[
    ("base_url", "https://api.openai.com/v1"),
    ("model", "gpt-5.4"),
    ("account_id", ""),
];

const OPENAI_REQUIRED: &[&str] = &["base_url", "model"];
const OPENAI_DEFAULTS: &[(&str, &str)] = &[
    ("base_url", "https://api.openai.com/v1"),
    ("model", "gpt-5.4"),
];

const OPENAI_COMPAT_DEFAULTS: &[(&str, &str)] = &[
    ("base_url", "https://api.openai.com/v1"),
    ("model", "qwen3.5-plus"),
];

const OPENROUTER_REQUIRED: &[&str] = &["model"];
const OPENROUTER_OPTIONAL: &[&str] = &["base_url", "http_referer", "x_title", "app_categories"];
const OPENROUTER_DEFAULTS: &[(&str, &str)] = &[
    ("base_url", "https://openrouter.ai/api/v1"),
    ("model", "moonshotai/kimi-k2.6"),
];

const ANTHROPIC_REQUIRED: &[&str] = &["base_url", "model"];
const ANTHROPIC_OPTIONAL: &[&str] = &["client_name", "user_agent"];
const ANTHROPIC_DEFAULTS: &[(&str, &str)] = &[
    ("base_url", "https://api.anthropic.com/v1"),
    (
        "model",
        alan_llm::anthropic_messages::DEFAULT_ANTHROPIC_MESSAGES_MODEL,
    ),
    ("client_name", ""),
    ("user_agent", ""),
];

const GEMINI_REQUIRED: &[&str] = &["location", "model"];
const GEMINI_OPTIONAL: &[&str] = &["project_id", "base_url"];
const GEMINI_DEFAULTS: &[(&str, &str)] = &[
    ("project_id", ""),
    ("location", "global"),
    ("model", alan_llm::gemini_catalog::GEMINI_DEFAULT_MODEL),
];

const PROVIDER_CATALOG: [ProviderDescriptor; 8] = [
    ProviderDescriptor {
        provider_id: LlmProvider::OpenAiResponses,
        display_name: "OpenAI Responses API",
        first_party: true,
        credential_kind: CredentialKind::SecretString,
        credential_optional: false,
        supports_browser_login: false,
        supports_device_login: false,
        supports_secret_entry: true,
        supports_logout: false,
        supports_test: true,
        required_settings: OPENAI_REQUIRED,
        optional_settings: &[],
        default_settings: OPENAI_DEFAULTS,
    },
    ProviderDescriptor {
        provider_id: LlmProvider::Chatgpt,
        display_name: "ChatGPT (Sign in with ChatGPT)",
        first_party: true,
        credential_kind: CredentialKind::ManagedOauth,
        credential_optional: false,
        supports_browser_login: true,
        supports_device_login: false,
        supports_secret_entry: false,
        supports_logout: true,
        supports_test: true,
        required_settings: CHATGPT_REQUIRED,
        optional_settings: CHATGPT_OPTIONAL,
        default_settings: CHATGPT_DEFAULTS,
    },
    ProviderDescriptor {
        provider_id: LlmProvider::GoogleGeminiGenerateContent,
        display_name: "Google Cloud Vertex AI",
        first_party: true,
        credential_kind: CredentialKind::AmbientCloudAuth,
        credential_optional: true,
        supports_browser_login: true,
        supports_device_login: false,
        supports_secret_entry: true,
        supports_logout: true,
        supports_test: true,
        required_settings: GEMINI_REQUIRED,
        optional_settings: GEMINI_OPTIONAL,
        default_settings: GEMINI_DEFAULTS,
    },
    ProviderDescriptor {
        provider_id: LlmProvider::OpenRouter,
        display_name: "OpenRouter",
        first_party: true,
        credential_kind: CredentialKind::SecretString,
        credential_optional: false,
        supports_browser_login: true,
        supports_device_login: false,
        supports_secret_entry: true,
        supports_logout: false,
        supports_test: true,
        required_settings: OPENROUTER_REQUIRED,
        optional_settings: OPENROUTER_OPTIONAL,
        default_settings: OPENROUTER_DEFAULTS,
    },
    ProviderDescriptor {
        provider_id: LlmProvider::TypesafeEvaluation,
        display_name: "TypeSafe Choice",
        first_party: false,
        credential_kind: CredentialKind::SecretString,
        credential_optional: false,
        supports_browser_login: false,
        supports_device_login: false,
        supports_secret_entry: true,
        supports_logout: true,
        supports_test: true,
        required_settings: &["model"],
        optional_settings: &[],
        default_settings: &[("model", "jev-1.13.0")],
    },
    ProviderDescriptor {
        provider_id: LlmProvider::OpenAiChatCompletions,
        display_name: "OpenAI Chat Completions API",
        first_party: false,
        credential_kind: CredentialKind::SecretString,
        credential_optional: false,
        supports_browser_login: false,
        supports_device_login: false,
        supports_secret_entry: true,
        supports_logout: false,
        supports_test: true,
        required_settings: OPENAI_REQUIRED,
        optional_settings: &[],
        default_settings: OPENAI_DEFAULTS,
    },
    ProviderDescriptor {
        provider_id: LlmProvider::OpenAiChatCompletionsCompatible,
        display_name: "OpenAI Chat Completions API-compatible",
        first_party: false,
        credential_kind: CredentialKind::SecretString,
        credential_optional: false,
        supports_browser_login: false,
        supports_device_login: false,
        supports_secret_entry: true,
        supports_logout: false,
        supports_test: true,
        required_settings: OPENAI_REQUIRED,
        optional_settings: &[],
        default_settings: OPENAI_COMPAT_DEFAULTS,
    },
    ProviderDescriptor {
        provider_id: LlmProvider::AnthropicMessages,
        display_name: "Anthropic Messages API (protocol)",
        first_party: false,
        credential_kind: CredentialKind::SecretString,
        credential_optional: false,
        supports_browser_login: false,
        supports_device_login: false,
        supports_secret_entry: true,
        supports_logout: false,
        supports_test: true,
        required_settings: ANTHROPIC_REQUIRED,
        optional_settings: ANTHROPIC_OPTIONAL,
        default_settings: ANTHROPIC_DEFAULTS,
    },
];

pub fn provider_catalog() -> &'static [ProviderDescriptor] {
    &PROVIDER_CATALOG
}

pub fn default_profile_source() -> String {
    "managed".to_string()
}

/// Stable sentinel for legacy metadata whose creation or update time is unknown.
pub fn default_profile_timestamp() -> DateTime<Utc> {
    DateTime::<Utc>::UNIX_EPOCH
}

const RETIRED_CHATGPT_CODEX_BASE_URL: &str = "https://chatgpt.com/backend-api/codex";

pub fn normalize_profile_settings(
    provider: LlmProvider,
    settings: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let Some(descriptor) = provider_descriptor(provider) else {
        return settings.clone();
    };
    let mut normalized = BTreeMap::new();
    for (key, value) in descriptor.default_settings {
        normalized.insert((*key).to_string(), (*value).to_string());
    }
    for (key, value) in settings {
        normalized.insert(key.clone(), value.clone());
    }
    if provider == LlmProvider::Chatgpt
        && normalized.get("base_url").is_some_and(|url| {
            url.trim()
                .trim_end_matches('/')
                .eq_ignore_ascii_case(RETIRED_CHATGPT_CODEX_BASE_URL)
        })
        && let Some((_, default_base_url)) = descriptor
            .default_settings
            .iter()
            .find(|(key, _)| *key == "base_url")
    {
        normalized.insert("base_url".to_string(), (*default_base_url).to_string());
    }
    normalized
}

pub fn validate_profile_settings(
    provider: LlmProvider,
    settings: &BTreeMap<String, String>,
) -> anyhow::Result<()> {
    let Some(descriptor) = provider_descriptor(provider) else {
        anyhow::bail!("Provider `{}` is retired or unknown", provider.as_str());
    };
    if let Some(url) = settings.get("base_url") {
        alan_llmfs::validate_base_url(url)?;
    }
    if let Some(preset) = settings.get("preset") {
        anyhow::ensure!(
            alan_llm::routing::ProviderPreset::from_name(preset).is_some(),
            "unknown provider preset"
        );
    }
    if let Some(driver) = settings.get("driver") {
        anyhow::ensure!(
            alan_llm::routing::ProtocolDriver::from_name(driver)
                == Some(crate::connection::project::driver_for_provider(provider)),
            "driver does not match provider adapter"
        );
    }
    if let Some(raw_headers) = settings.get("custom_headers") {
        anyhow::ensure!(
            provider != LlmProvider::TypesafeEvaluation,
            "Provider `{}` does not support setting `custom_headers`",
            provider.as_str()
        );
        crate::connection::provider_packages::parse_custom_headers(raw_headers)?;
    }
    if let Some(auth_mode) = settings.get("auth_mode") {
        let mode = auth_mode.trim();
        anyhow::ensure!(
            matches!(
                provider,
                LlmProvider::OpenAiChatCompletionsCompatible | LlmProvider::OpenAiResponses
            ),
            "Provider `{}` does not support setting `auth_mode`",
            provider.as_str()
        );
        anyhow::ensure!(
            mode.eq_ignore_ascii_case("none") || mode.eq_ignore_ascii_case("api_key"),
            "unsupported auth_mode `{auth_mode}` (expected `none` or `api_key`)"
        );
    }
    for key in descriptor.required_settings {
        let value = settings
            .get(*key)
            .map(|value| value.trim())
            .unwrap_or_default();
        if value.is_empty() {
            anyhow::bail!(
                "Provider `{}` requires setting `{}`",
                provider.as_str(),
                key
            );
        }
    }
    let allowed_keys: std::collections::BTreeSet<&str> = descriptor
        .required_settings
        .iter()
        .chain(descriptor.optional_settings.iter())
        .copied()
        .collect();
    for key in settings.keys() {
        if !allowed_keys.contains(key.as_str())
            && !matches!(
                key.as_str(),
                "preset" | "driver" | "custom_headers" | "auth_mode"
            )
        {
            anyhow::bail!(
                "Provider `{}` does not support setting `{}`",
                provider.as_str(),
                key
            );
        }
    }
    if provider == LlmProvider::TypesafeEvaluation {
        alan_llm::TypesafeEvaluationClient::validate_model(&settings["model"])?;
    }
    Ok(())
}

pub fn default_credential_backend(kind: CredentialKind) -> &'static str {
    match kind {
        CredentialKind::ManagedOauth => CHATGPT_AUTH_BACKEND,
        CredentialKind::SecretString => SECRET_STORE_BACKEND,
        CredentialKind::AmbientCloudAuth => AMBIENT_BACKEND,
    }
}

pub fn sanitize_identifier(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut sanitized = String::with_capacity(trimmed.len());
    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            sanitized.push(ch);
        } else {
            return None;
        }
    }
    Some(sanitized)
}

fn validate_safe_absolute_path(label: &str, path: &Path) -> anyhow::Result<()> {
    if !path.is_absolute() {
        anyhow::bail!("{label} must be absolute: {}", path.display());
    }
    if path
        .components()
        .any(|component| matches!(component, Component::CurDir | Component::ParentDir))
    {
        anyhow::bail!(
            "{label} must not contain relative components: {}",
            path.display()
        );
    }
    Ok(())
}

fn apply_resolved_profile_metadata_to_config(
    resolved: &ResolvedConnectionProfile,
    config: &mut Config,
) {
    config.reset_internal_provider_config();
    config.connection_profile = Some(resolved.profile_id.clone());
    config.llm_provider_preset = resolved
        .settings
        .get("preset")
        .and_then(|name| alan_llm::routing::ProviderPreset::from_name(name));
    config.llm_allow_no_auth = crate::connection::provider_packages::profile_allows_no_auth(
        resolved.provider,
        &resolved.settings,
    );
    config.llm_custom_headers = resolved
        .settings
        .get("custom_headers")
        .and_then(|raw| crate::connection::provider_packages::parse_custom_headers(raw).ok())
        .unwrap_or_default();
    match resolved.provider {
        LlmProvider::TypesafeEvaluation => {
            config.llm_provider = LlmProvider::TypesafeEvaluation;
            config.typesafe_model = resolved.settings.get("model").cloned().unwrap_or_default();
        }

        LlmProvider::Chatgpt => {
            config.llm_provider = LlmProvider::Chatgpt;
            config.chatgpt_base_url = resolved.settings["base_url"].clone();
            config.chatgpt_model = resolved.settings["model"].clone();
            let account_id = resolved.settings["account_id"].trim().to_string();
            config.chatgpt_account_id = if account_id.is_empty() {
                None
            } else {
                Some(account_id)
            };
        }
        LlmProvider::OpenAiResponses => {
            config.llm_provider = LlmProvider::OpenAiResponses;
            config.openai_responses_base_url = resolved.settings["base_url"].clone();
            config.openai_responses_model = resolved.settings["model"].clone();
        }
        LlmProvider::OpenAiChatCompletions => {
            config.llm_provider = LlmProvider::OpenAiChatCompletions;
            config.openai_chat_completions_base_url = resolved.settings["base_url"].clone();
            config.openai_chat_completions_model = resolved.settings["model"].clone();
        }
        LlmProvider::OpenAiChatCompletionsCompatible => {
            config.llm_provider = LlmProvider::OpenAiChatCompletionsCompatible;
            config.openai_chat_completions_compatible_managed_oauth =
                resolved.credential_kind == CredentialKind::ManagedOauth;
            config.openai_chat_completions_compatible_base_url =
                resolved.settings["base_url"].clone();
            config.openai_chat_completions_compatible_model = resolved.settings["model"].clone();
        }
        LlmProvider::OpenRouter => {
            config.llm_provider = LlmProvider::OpenRouter;
            config.openrouter_base_url = resolved
                .settings
                .get("base_url")
                .cloned()
                .unwrap_or_else(|| "https://openrouter.ai/api/v1".to_string());
            config.openrouter_model = resolved.settings["model"].clone();
            config.openrouter_http_referer = resolved
                .settings
                .get("http_referer")
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty());
            config.openrouter_x_title = resolved
                .settings
                .get("x_title")
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty());
            config.openrouter_app_categories = resolved
                .settings
                .get("app_categories")
                .map(|value| {
                    value
                        .split(',')
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
        }
        LlmProvider::AnthropicMessages => {
            config.llm_provider = LlmProvider::AnthropicMessages;
            config.anthropic_messages_base_url = resolved.settings["base_url"].clone();
            config.anthropic_messages_model = resolved.settings["model"].clone();
            config.anthropic_messages_client_name = resolved
                .settings
                .get("client_name")
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty());
            config.anthropic_messages_user_agent = resolved
                .settings
                .get("user_agent")
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty());
        }
        LlmProvider::GoogleGeminiGenerateContent => {
            config.llm_provider = LlmProvider::GoogleGeminiGenerateContent;
            config.google_gemini_generate_content_base_url = resolved
                .settings
                .get("base_url")
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty());
            config.google_gemini_generate_content_project_id = resolved
                .settings
                .get("project_id")
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty());
            config.google_gemini_generate_content_location = resolved.settings["location"].clone();
            config.google_gemini_generate_content_model = resolved.settings["model"].clone();
        }
    }
}

#[cfg(test)]
#[path = "connection_profile_tests.rs"]
mod tests;

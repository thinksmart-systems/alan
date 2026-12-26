//! Host credential-store adapter used while materializing callable connections.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};

use alan_agent_engine::runtime::tool_packages::{EphemeralSecretFile, validate_adc_json_payload};
use alan_agent_engine::tools::ToolSecretResolver;
use alan_agent_engine::{Config, LlmProvider};
use alan_service_manager::{ConnectionsFile, CredentialKind, ResolvedConnectionProfile};
use anyhow::Context;
use serde::{Deserialize, Serialize};

const SECRET_STORE_FILE_NAME: &str = "secrets.toml";

/// Short-lived `0600` ADC JSON file projected from Host Store for one confined Tool call.
pub type EphemeralAdcFile = EphemeralSecretFile;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct SecretStoreFile {
    #[serde(default)]
    secrets: BTreeMap<String, String>,
    // Retain explicit logout across legacy native-store fallback and process restarts.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    revoked: BTreeSet<String>,
}

/// Explicit Host credential-store binding. Connection Service receives only
/// metadata and opaque references; secret bytes never enter its file tree.
#[derive(Clone)]
pub struct SecretStore {
    credentials_dir: PathBuf,
    resolved_secrets: BTreeMap<String, String>,
}

impl std::fmt::Debug for SecretStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SecretStore")
            .field("credentials_dir", &self.credentials_dir)
            .field("resolved_secret_count", &self.resolved_secrets.len())
            .finish()
    }
}

impl SecretStore {
    pub fn from_directory(credentials_dir: &Path) -> anyhow::Result<Self> {
        validate_safe_absolute_path("Host credential directory", credentials_dir)?;
        Ok(Self {
            credentials_dir: credentials_dir.to_path_buf(),
            resolved_secrets: BTreeMap::new(),
        })
    }

    pub fn with_resolved_secret(
        credentials_dir: &Path,
        credential_id: &str,
        secret: String,
    ) -> anyhow::Result<Self> {
        let mut store = Self::from_directory(credentials_dir)?;
        let credential_id = validated_identifier_component("credential id", credential_id)?;
        store
            .resolved_secrets
            .insert(credential_id.to_string(), secret);
        Ok(store)
    }

    /// Validate credential storage without changing secrets or consulting native providers.
    pub fn validate_for_migration(&self) -> anyhow::Result<()> {
        let stored = self
            .read_secret_file()
            .map_err(|_| anyhow::anyhow!("invalid migration credential store"))?;
        for (id, secret) in &stored.secrets {
            validated_identifier_component("credential id", id)?;
            anyhow::ensure!(
                !secret.trim().is_empty() && !stored.revoked.contains(id),
                "invalid stored credential state"
            );
        }
        for id in &stored.revoked {
            validated_identifier_component("credential id", id)?;
        }
        Ok(())
    }

    /// Require local material or an explicit revocation, preserving logged-out state.
    pub fn validate_credential_for_migration(&self, credential_id: &str) -> anyhow::Result<()> {
        let credential_id = validated_identifier_component("credential id", credential_id)?;
        self.validate_for_migration()?;
        let stored = self
            .read_secret_file()
            .map_err(|_| anyhow::anyhow!("invalid migration credential store"))?;
        anyhow::ensure!(
            stored.secrets.contains_key(credential_id) || stored.revoked.contains(credential_id),
            "credential backing is missing"
        );
        Ok(())
    }

    pub fn load(&self, credential_id: &str) -> anyhow::Result<Option<String>> {
        let credential_id = validated_identifier_component("credential id", credential_id)?;
        let secrets = self.read_secret_file()?;
        if secrets.revoked.contains(credential_id) {
            return Ok(None);
        }
        Ok(secrets
            .secrets
            .get(credential_id)
            .or_else(|| self.resolved_secrets.get(credential_id))
            .cloned())
    }

    /// Store or update a named secret in Host Store `secrets.toml` without echoing bytes.
    pub fn set_named_secret(&self, credential_id: &str, secret: &str) -> anyhow::Result<()> {
        let credential_id = validated_identifier_component("credential id", credential_id)?;
        let trimmed = secret.trim();
        anyhow::ensure!(
            !trimmed.is_empty(),
            "secret for `{credential_id}` must not be empty"
        );
        anyhow::ensure!(
            !trimmed.contains('\0'),
            "secret for `{credential_id}` contains invalid null bytes"
        );
        self.save(credential_id, trimmed)
    }

    /// Resolve a named secret from Host Store `secrets.toml` (`None` when absent or revoked).
    pub fn resolve_named_secret(&self, credential_id: &str) -> anyhow::Result<Option<String>> {
        self.load(credential_id)
    }

    /// Project a stored JSON ADC credential into an ephemeral `0600` file inside `tmp_dir`.
    pub fn project_ephemeral_adc_file(
        &self,
        credential_id: &str,
        tmp_dir: &Path,
    ) -> anyhow::Result<Option<EphemeralAdcFile>> {
        let Some(payload) = self.resolve_named_secret(credential_id)? else {
            return Ok(None);
        };
        validate_adc_json_payload(&payload, credential_id)?;
        let file = EphemeralSecretFile::create_0600(tmp_dir, "alan-adc", payload.as_bytes())?;
        Ok(Some(file))
    }

    pub fn save(&self, credential_id: &str, secret: &str) -> anyhow::Result<()> {
        let credential_id = validated_identifier_component("credential id", credential_id)?;
        let _lock = self.lock()?;
        let mut secrets = self.read_secret_file()?;
        secrets
            .secrets
            .insert(credential_id.to_string(), secret.trim().to_string());
        secrets.revoked.remove(credential_id);
        self.write_secret_file(&secrets)
    }

    pub fn delete(&self, credential_id: &str) -> anyhow::Result<bool> {
        let credential_id = validated_identifier_component("credential id", credential_id)?;
        let _lock = self.lock()?;
        let mut secrets = self.read_secret_file()?;
        let removed = secrets.secrets.remove(credential_id).is_some()
            || (!secrets.revoked.contains(credential_id)
                && self.resolved_secrets.contains_key(credential_id));
        let newly_revoked = secrets.revoked.insert(credential_id.to_string());
        let changed = removed || newly_revoked;
        if changed {
            self.write_secret_file(&secrets)?;
        }
        Ok(changed)
    }

    fn lock(&self) -> anyhow::Result<std::fs::File> {
        std::fs::create_dir_all(&self.credentials_dir)?;
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let lock = options.open(self.credentials_dir.join("secrets.toml.lock"))?;
        anyhow::ensure!(
            lock.metadata()?.is_file(),
            "secret store lock is not a regular file"
        );
        lock.lock()?;
        Ok(lock)
    }

    fn secret_file_path(&self) -> anyhow::Result<PathBuf> {
        let path = self.credentials_dir.join(SECRET_STORE_FILE_NAME);
        validate_safe_absolute_path("secret store path", &path)?;
        Ok(path)
    }

    fn read_secret_file(&self) -> anyhow::Result<SecretStoreFile> {
        let path = self.secret_file_path()?;
        match std::fs::read_to_string(&path) {
            Ok(content) => toml::from_str(&content)
                .with_context(|| format!("failed to parse secret store {}", path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(SecretStoreFile::default())
            }
            Err(error) => Err(error)
                .with_context(|| format!("failed to read secret store {}", path.display())),
        }
    }

    fn write_secret_file(&self, secret_file: &SecretStoreFile) -> anyhow::Result<()> {
        let path = self.secret_file_path()?;
        if secret_file.secrets.is_empty() && secret_file.revoked.is_empty() {
            match std::fs::remove_file(&path) {
                Ok(()) => std::fs::File::open(&self.credentials_dir)?.sync_all()?,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error).context("failed to remove secret store"),
            }
            return Ok(());
        }
        let rendered = toml::to_string_pretty(secret_file)
            .context("failed to encode secret store while saving")?;
        let mut staged = tempfile::NamedTempFile::new_in(&self.credentials_dir)?;
        staged.write_all(rendered.as_bytes())?;
        staged.as_file().sync_all()?;
        staged
            .persist(&path)
            .context("failed to replace secret store")?;
        std::fs::File::open(&self.credentials_dir)?.sync_all()?;
        Ok(())
    }
}

impl ToolSecretResolver for SecretStore {
    fn resolve_named_secret(&self, credential_id: &str) -> anyhow::Result<Option<String>> {
        self.resolve_named_secret(credential_id)
    }
}

impl alan_service_manager::CredentialProbe for SecretStore {
    fn has_credential(&self, credential_id: &str) -> bool {
        self.load(credential_id)
            .ok()
            .flatten()
            .is_some_and(|value| !value.trim().is_empty())
    }
}

/// Resolve Connection Service metadata, then project Host-owned credential
/// material into the runtime provider config without exposing it to the service.
pub fn apply_profile_to_config(
    connections: &ConnectionsFile,
    profile_id: Option<&str>,
    secret_store: &SecretStore,
    config: &mut Config,
) -> anyhow::Result<ResolvedConnectionProfile> {
    let resolved = connections.apply_profile_metadata_to_config(profile_id, config)?;
    if resolved.provider == LlmProvider::Chatgpt
        || (resolved.provider == LlmProvider::OpenAiChatCompletionsCompatible
            && resolved.credential_kind == CredentialKind::ManagedOauth)
    {
        return Ok(resolved);
    }
    if resolved.provider == LlmProvider::GoogleGeminiGenerateContent {
        config.google_gemini_generate_content_api_key = None;
        if resolved.credential_kind == CredentialKind::SecretString
            && let Some(credential_id) = resolved.credential_id.as_deref()
        {
            let api_key = secret_store.load(credential_id)?.ok_or_else(|| {
                anyhow::anyhow!(
                    "Credential `{credential_id}` for profile `{}` is missing a secret",
                    resolved.profile_id
                )
            })?;
            config.google_gemini_generate_content_api_key = Some(api_key);
        }
        return Ok(resolved);
    }
    let Some(credential_id) = resolved.credential_id.as_deref() else {
        if alan_service_manager::provider_packages::profile_allows_no_auth(
            resolved.provider,
            &resolved.settings,
        ) {
            return Ok(resolved);
        }
        anyhow::bail!("Profile `{}` is missing a credential", resolved.profile_id);
    };
    let api_key = secret_store.load(credential_id)?.ok_or_else(|| {
        anyhow::anyhow!(
            "Credential `{credential_id}` for profile `{}` is missing a secret",
            resolved.profile_id
        )
    })?;
    match resolved.provider {
        LlmProvider::TypesafeEvaluation => config.typesafe_api_key = Some(api_key),
        LlmProvider::OpenAiResponses => config.openai_responses_api_key = Some(api_key),
        LlmProvider::OpenAiChatCompletions => {
            config.openai_chat_completions_api_key = Some(api_key)
        }
        LlmProvider::OpenAiChatCompletionsCompatible => {
            config.openai_chat_completions_compatible_api_key = Some(api_key)
        }
        LlmProvider::OpenRouter => config.openrouter_api_key = Some(api_key),
        LlmProvider::AnthropicMessages => config.anthropic_messages_api_key = Some(api_key),
        LlmProvider::Chatgpt | LlmProvider::GoogleGeminiGenerateContent => {
            unreachable!()
        }
    }
    Ok(resolved)
}

fn validated_identifier_component<'a>(label: &str, value: &'a str) -> anyhow::Result<&'a str> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || !trimmed
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    {
        anyhow::bail!("invalid {label} `{value}`");
    }
    Ok(trimmed)
}

fn validate_safe_absolute_path(label: &str, path: &Path) -> anyhow::Result<()> {
    if !path.is_absolute() {
        anyhow::bail!("{label} must be absolute: {}", path.display());
    }
    if path.components().any(|component| {
        matches!(
            component,
            std::path::Component::CurDir | std::path::Component::ParentDir
        )
    }) {
        anyhow::bail!(
            "{label} must not contain relative components: {}",
            path.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use alan_service_manager::{
        ConnectionCredential, ConnectionProfile, default_credential_backend,
    };

    use super::*;

    #[test]
    fn secret_store_round_trips_secret() {
        let temp = tempfile::tempdir().unwrap();
        let store = SecretStore::from_directory(temp.path()).unwrap();
        store.save("kimi", "sk-test").unwrap();
        assert_eq!(store.load("kimi").unwrap().as_deref(), Some("sk-test"));
        assert!(store.delete("kimi").unwrap());
        assert_eq!(store.load("kimi").unwrap(), None);
    }

    #[test]
    fn independent_processes_preserve_secret_updates() {
        const CHILD_ROOT: &str = "ALAN_SECRET_TEST_ROOT";
        if let Some(root) = std::env::var_os(CHILD_ROOT) {
            let store = SecretStore::from_directory(Path::new(&root)).unwrap();
            let prefix = std::env::var("ALAN_SECRET_TEST_PREFIX").unwrap();
            for index in 0..16 {
                store
                    .save(&format!("{prefix}-{index}"), "test-secret")
                    .unwrap();
            }
            for index in 0..8 {
                assert!(store.delete(&format!("{prefix}-{index}")).unwrap());
            }
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let children = (0..4)
            .map(|index| {
                std::process::Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "secret_store::tests::independent_processes_preserve_secret_updates",
                    ])
                    .env(CHILD_ROOT, temp.path())
                    .env("ALAN_SECRET_TEST_PREFIX", format!("writer-{index}"))
                    .stdout(std::process::Stdio::null())
                    .spawn()
                    .unwrap()
            })
            .collect::<Vec<_>>();
        for mut child in children {
            assert!(child.wait().unwrap().success());
        }
        let store = SecretStore::from_directory(temp.path()).unwrap();
        assert_eq!(store.read_secret_file().unwrap().secrets.len(), 32);
        for writer in 0..4 {
            for index in 8..16 {
                assert_eq!(
                    store
                        .load(&format!("writer-{writer}-{index}"))
                        .unwrap()
                        .as_deref(),
                    Some("test-secret")
                );
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(store.secret_file_path().unwrap())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn explicit_updates_and_logout_override_legacy_native_secrets() {
        let temp = tempfile::tempdir().unwrap();
        let fallback =
            || SecretStore::with_resolved_secret(temp.path(), "native", "legacy".into()).unwrap();
        let reader = fallback();
        let writer = SecretStore::from_directory(temp.path()).unwrap();
        assert_eq!(reader.load("native").unwrap().as_deref(), Some("legacy"));
        writer.save("native", "replacement").unwrap();
        assert_eq!(
            reader.load("native").unwrap().as_deref(),
            Some("replacement")
        );
        assert!(writer.delete("native").unwrap());
        assert_eq!(reader.load("native").unwrap(), None);
        assert_eq!(fallback().load("native").unwrap(), None);
        writer.save("native", "renewed").unwrap();
        assert_eq!(
            fallback().load("native").unwrap().as_deref(),
            Some("renewed")
        );
        assert!(reader.delete("native").unwrap());
        assert!(!reader.delete("native").unwrap());
    }

    #[test]
    fn logout_reports_a_new_revocation_of_a_native_fallback() {
        let temp = tempfile::tempdir().unwrap();
        let live =
            SecretStore::with_resolved_secret(temp.path(), "native", "legacy".into()).unwrap();
        let logout = SecretStore::from_directory(temp.path()).unwrap();

        assert_eq!(live.load("native").unwrap().as_deref(), Some("legacy"));
        assert!(logout.delete("native").unwrap());
        assert_eq!(live.load("native").unwrap(), None);
        assert!(!logout.delete("native").unwrap());
    }

    #[test]
    fn resolved_host_secret_is_not_exposed_by_debug_output() {
        let temp = tempfile::tempdir().unwrap();
        let store =
            SecretStore::with_resolved_secret(temp.path(), "native", "host-secret".to_string())
                .unwrap();

        assert_eq!(
            store.load("native").unwrap().as_deref(),
            Some("host-secret")
        );
        assert_eq!(store.load("missing").unwrap(), None);
        assert!(!format!("{store:?}").contains("host-secret"));
    }

    #[test]
    fn secret_store_uses_only_the_explicit_host_credentials_directory() {
        let temp = tempfile::tempdir().unwrap();
        let credentials = temp.path().join("host-store/dev/credentials");
        let store = SecretStore::from_directory(&credentials).unwrap();

        store.save("dev-profile", "sk-dev").unwrap();

        assert!(
            std::fs::read_to_string(credentials.join("secrets.toml"))
                .unwrap()
                .contains("sk-dev")
        );
        assert!(
            !temp
                .path()
                .join("host-store/stable/credentials/secrets.toml")
                .exists()
        );
    }

    #[test]
    fn host_projection_skips_secret_loading_for_opencode_managed_oauth() {
        let temp = tempfile::tempdir().unwrap();
        let store = SecretStore::from_directory(temp.path()).unwrap();
        let id = "opencode-go";
        let provider = LlmProvider::OpenAiChatCompletionsCompatible;
        let kind = CredentialKind::ManagedOauth;
        let connections = ConnectionsFile {
            credentials: BTreeMap::from([(
                id.into(),
                ConnectionCredential {
                    kind,
                    provider_family: provider,
                    label: id.into(),
                    backend: default_credential_backend(kind).into(),
                },
            )]),
            profiles: BTreeMap::from([(
                id.into(),
                ConnectionProfile {
                    provider,
                    label: None,
                    credential_id: Some(id.into()),
                    created_at: "2026-01-01T00:00:00Z".parse().unwrap(),
                    updated_at: "2026-01-01T00:00:00Z".parse().unwrap(),
                    source: "managed".into(),
                    settings: BTreeMap::from([("preset".into(), "opencode_go".into())]),
                },
            )]),
            ..ConnectionsFile::default()
        };
        std::fs::write(temp.path().join(SECRET_STORE_FILE_NAME), "invalid TOML").unwrap();
        assert!(store.load(id).is_err());

        let mut config = Config::default();
        let resolved =
            apply_profile_to_config(&connections, Some(id), &store, &mut config).unwrap();

        assert_eq!(resolved.credential_kind, kind);
        assert!(config.openai_chat_completions_compatible_managed_oauth);
        assert!(config.openai_chat_completions_compatible_api_key.is_none());
    }

    #[test]
    fn host_projection_combines_profile_metadata_with_secret_material() {
        let temp = tempfile::tempdir().unwrap();
        let store = SecretStore::from_directory(temp.path()).unwrap();
        store.save("openrouter-main", "sk-or").unwrap();
        let connections = ConnectionsFile {
            credentials: BTreeMap::from([(
                "openrouter-main".to_string(),
                ConnectionCredential {
                    kind: CredentialKind::SecretString,
                    provider_family: LlmProvider::OpenRouter,
                    label: "OpenRouter credential".to_string(),
                    backend: default_credential_backend(CredentialKind::SecretString).to_string(),
                },
            )]),
            profiles: BTreeMap::from([(
                "openrouter-main".to_string(),
                ConnectionProfile {
                    provider: LlmProvider::OpenRouter,
                    label: Some("OpenRouter".to_string()),
                    credential_id: Some("openrouter-main".to_string()),
                    created_at: "2026-01-01T00:00:00Z".parse().unwrap(),
                    updated_at: "2026-01-01T00:00:00Z".parse().unwrap(),
                    source: "managed".to_string(),
                    settings: BTreeMap::from([
                        ("http_referer".to_string(), "https://alan.local".to_string()),
                        ("x_title".to_string(), "alan".to_string()),
                        (
                            "app_categories".to_string(),
                            "cli-agent,devtool".to_string(),
                        ),
                    ]),
                },
            )]),
            ..ConnectionsFile::default()
        };
        let mut config = Config::default();

        let resolved =
            apply_profile_to_config(&connections, Some("openrouter-main"), &store, &mut config)
                .unwrap();

        assert_eq!(resolved.provider, LlmProvider::OpenRouter);
        assert_eq!(config.llm_provider, LlmProvider::OpenRouter);
        assert_eq!(config.openrouter_api_key.as_deref(), Some("sk-or"));
        assert_eq!(config.openrouter_base_url, "https://openrouter.ai/api/v1");
        assert_eq!(config.openrouter_model, "moonshotai/kimi-k2.6");
        assert_eq!(
            config.openrouter_http_referer.as_deref(),
            Some("https://alan.local")
        );
        assert_eq!(config.openrouter_x_title.as_deref(), Some("alan"));
        assert_eq!(
            config.openrouter_app_categories,
            vec!["cli-agent", "devtool"]
        );
    }

    #[test]
    fn host_projection_supports_vertex_express_key() {
        let temp = tempfile::tempdir().unwrap();
        let store = SecretStore::from_directory(temp.path()).unwrap();
        store.save("vertex-express", "vk-secret").unwrap();
        let connections = ConnectionsFile {
            credentials: BTreeMap::from([(
                "vertex-express".to_string(),
                ConnectionCredential {
                    kind: CredentialKind::SecretString,
                    provider_family: LlmProvider::GoogleGeminiGenerateContent,
                    label: "Vertex Express".to_string(),
                    backend: default_credential_backend(CredentialKind::SecretString).to_string(),
                },
            )]),
            profiles: BTreeMap::from([(
                "vertex-express".to_string(),
                ConnectionProfile {
                    provider: LlmProvider::GoogleGeminiGenerateContent,
                    label: None,
                    credential_id: Some("vertex-express".to_string()),
                    created_at: "2026-01-01T00:00:00Z".parse().unwrap(),
                    updated_at: "2026-01-01T00:00:00Z".parse().unwrap(),
                    source: "managed".to_string(),
                    settings: BTreeMap::new(),
                },
            )]),
            ..ConnectionsFile::default()
        };

        let mut vertex_config = Config::default();
        apply_profile_to_config(
            &connections,
            Some("vertex-express"),
            &store,
            &mut vertex_config,
        )
        .unwrap();
        assert_eq!(
            vertex_config.llm_provider,
            LlmProvider::GoogleGeminiGenerateContent
        );
        assert_eq!(
            vertex_config
                .google_gemini_generate_content_api_key
                .as_deref(),
            Some("vk-secret")
        );
    }

    #[test]
    fn named_secret_and_ephemeral_adc_helpers_round_trip_and_cleanup() {
        let temp = tempfile::tempdir().unwrap();
        let store = SecretStore::from_directory(&temp.path().join("creds")).unwrap();
        let tmp_dir = temp.path().join("tmp");

        assert!(store.set_named_secret("gemini-api-key", "   ").is_err());
        store
            .set_named_secret("gemini-api-key", "  gk-secret-123  ")
            .unwrap();
        assert_eq!(
            store
                .resolve_named_secret("gemini-api-key")
                .unwrap()
                .as_deref(),
            Some("gk-secret-123")
        );

        let resolver: &dyn ToolSecretResolver = &store;
        assert_eq!(
            resolver
                .resolve_named_secret("gemini-api-key")
                .unwrap()
                .as_deref(),
            Some("gk-secret-123")
        );

        assert!(
            store
                .project_ephemeral_adc_file("missing-adc", &tmp_dir)
                .unwrap()
                .is_none()
        );
        store
            .set_named_secret("bad-adc", "not-json-secret-value")
            .unwrap();
        let err = store
            .project_ephemeral_adc_file("bad-adc", &tmp_dir)
            .unwrap_err()
            .to_string();
        assert!(!err.contains("not-json-secret-value"), "{err}");

        let adc_payload = r#"{"type":"authorized_user","refresh_token":"tok"}"#;
        store.set_named_secret("colab-adc", adc_payload).unwrap();
        let adc_file = store
            .project_ephemeral_adc_file("colab-adc", &tmp_dir)
            .unwrap()
            .expect("adc file");
        let adc_path = adc_file.path().to_path_buf();
        assert_eq!(std::fs::read_to_string(&adc_path).unwrap(), adc_payload);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&adc_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        drop(adc_file);
        assert!(!adc_path.exists());
    }

    #[test]
    fn credential_probe_reports_presence_boolean_only_and_respects_revocation() {
        use alan_service_manager::CredentialProbe;

        let temp = tempfile::tempdir().unwrap();
        let store = SecretStore::from_directory(&temp.path().join("creds")).unwrap();
        assert!(!store.has_credential("gemini-api-key"));
        assert!(!store.has_credential("../escape"));

        store
            .set_named_secret("gemini-api-key", "super-secret-value")
            .unwrap();
        assert!(store.has_credential("gemini-api-key"));

        assert!(store.delete("gemini-api-key").unwrap());
        assert!(!store.has_credential("gemini-api-key"));
    }

    #[test]
    fn host_projection_allows_local_no_auth_custom_endpoints() {
        let temp = tempfile::tempdir().unwrap();
        let store = SecretStore::from_directory(temp.path()).unwrap();
        let connections = ConnectionsFile {
            profiles: BTreeMap::from([(
                "ollama".to_string(),
                ConnectionProfile {
                    provider: LlmProvider::OpenAiChatCompletionsCompatible,
                    label: Some("Local Ollama".to_string()),
                    credential_id: None,
                    created_at: "2026-01-01T00:00:00Z".parse().unwrap(),
                    updated_at: "2026-01-01T00:00:00Z".parse().unwrap(),
                    source: "managed".to_string(),
                    settings: BTreeMap::from([
                        (
                            "base_url".to_string(),
                            "http://localhost:11434/v1".to_string(),
                        ),
                        ("model".to_string(), "llama3.2".to_string()),
                        (
                            "custom_headers".to_string(),
                            r#"{"X-Local":"yes"}"#.to_string(),
                        ),
                    ]),
                },
            )]),
            ..ConnectionsFile::default()
        };

        let mut config = Config::default();
        let resolved =
            apply_profile_to_config(&connections, Some("ollama"), &store, &mut config).unwrap();
        assert!(resolved.credential_id.is_none());
        assert!(config.openai_chat_completions_compatible_api_key.is_none());
        assert!(config.llm_allow_no_auth);
        assert_eq!(
            config.llm_custom_headers.get("X-Local").map(String::as_str),
            Some("yes")
        );
        let provider_cfg = config.to_provider_config().unwrap();
        assert!(provider_cfg.api_key.is_none());
        assert!(provider_cfg.allow_no_auth);
        assert_eq!(
            provider_cfg
                .custom_headers
                .as_ref()
                .and_then(|h| h.get("X-Local"))
                .map(String::as_str),
            Some("yes")
        );
    }
}

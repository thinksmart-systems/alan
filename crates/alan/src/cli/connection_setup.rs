//! Shared Connection setup, probe, GCP project prioritization, and atomic upsert helpers.

use alan_agent_engine::LlmProvider;
use alan_auth::google::{GcpProject, ResolvedGoogleToken, resolve_vertex_access_token};
use alan_os_host::{
    HostCommandPlane, HostEndpointPaths, HostStorePaths, SecretStore, SystemStorePaths,
};
use alan_service_manager::{
    ConnectionCredential, ConnectionProfile, ConnectionService, ConnectionStoreBindings,
    ConnectionsFile, CredentialKind, ProviderPreset, default_credential_backend,
    normalize_profile_settings, validate_profile_settings,
};
use alan_shell::Shell;
use anyhow::{Context, Result};
use chrono::Utc;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

/// Open an in-process `/mnt/connections` shell backed by `ConnectionService`.
pub(crate) fn open_connection_shell(bindings: &ConnectionStoreBindings) -> Result<Shell> {
    let service = ConnectionService::open(bindings)?;
    let mut namespace = alan_kernel::Namespace::new();
    namespace.mount(
        "/mnt/connections",
        alan_ap::InProcessTransport::new(service.file_server()),
        alan_kernel::Access::ReadWrite,
    );
    Ok(Shell::new(alan_ap::InProcessTransport::new(Arc::new(
        alan_kernel::MountFs::new(namespace),
    ))))
}

/// Read current Connection metadata via `/mnt/connections/metadata`.
pub(crate) async fn load_connections_readonly() -> Result<ConnectionsFile> {
    Ok(connection_metadata().await?.1)
}

/// API-key presets offered by both guided login surfaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ApiKeyLoginPreset {
    pub(crate) preset: ProviderPreset,
    pub(crate) label: &'static str,
    pub(crate) env_var: &'static str,
    model: &'static str,
}

impl ApiKeyLoginPreset {
    // ProviderPreset currently owns endpoints and drivers. These are login defaults.
    pub(crate) const ALL: [Self; 4] = [
        Self {
            preset: ProviderPreset::CommandCode,
            label: "Command Code",
            env_var: "COMMAND_CODE_API_KEY",
            model: "deepseek/deepseek-v4-flash",
        },
        Self {
            preset: ProviderPreset::OpenCodeGo,
            label: "OpenCode Go",
            env_var: "OPENCODE_API_KEY",
            model: "kimi-k3",
        },
        Self {
            preset: ProviderPreset::OpenCodeZen,
            label: "OpenCode Zen",
            env_var: "OPENCODE_API_KEY",
            model: "deepseek-v4.1-flash-free",
        },
        Self {
            preset: ProviderPreset::DeepSeek,
            label: "DeepSeek",
            env_var: "DEEPSEEK_API_KEY",
            model: "deepseek-flash",
        },
    ];

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        let preset = ProviderPreset::from_name(name)?;
        Self::ALL.into_iter().find(|login| login.preset == preset)
    }

    pub(crate) fn env_key(self) -> Option<(&'static str, String)> {
        self.read_env_key(|var| std::env::var(var).ok())
    }

    fn read_env_key(self, read: impl Fn(&str) -> Option<String>) -> Option<(&'static str, String)> {
        if self.preset == ProviderPreset::CommandCode {
            first_env_key(&[self.env_var, "COMMANDCODE_API_KEY"], read)
        } else {
            first_env_key(&[self.env_var], read)
        }
    }

    pub(crate) fn browser_label(self) -> Option<&'static str> {
        match self.preset {
            ProviderPreset::CommandCode => Some("Sign in in browser (Recommended)"),
            ProviderPreset::OpenCodeGo | ProviderPreset::OpenCodeZen => {
                Some("Sign in with OpenCode Console in browser (Recommended)")
            }
            _ => None,
        }
    }

    pub(crate) fn is_opencode(self) -> bool {
        matches!(
            self.preset,
            ProviderPreset::OpenCodeGo | ProviderPreset::OpenCodeZen
        )
    }

    pub(super) fn settings(self) -> Result<BTreeMap<String, String>> {
        let driver = self.preset.preferred_driver();
        Ok(BTreeMap::from([
            ("preset".into(), self.preset.as_str().into()),
            ("driver".into(), driver.as_str().into()),
            (
                "base_url".into(),
                self.preset
                    .base_url(driver)
                    .context("preset endpoint missing")?
                    .into(),
            ),
            ("model".into(), self.model.into()),
        ]))
    }

    pub(crate) fn supports_public_key(self) -> bool {
        self.preset == ProviderPreset::OpenCodeZen
    }

    pub(crate) fn is_configured(self, connections: &ConnectionsFile) -> bool {
        connections.profiles.values().any(|profile| {
            profile.settings.get("preset").map(String::as_str) == Some(self.preset.as_str())
        })
    }
}

pub(super) fn env_key(vars: &[&'static str]) -> Option<(&'static str, String)> {
    first_env_key(vars, |var| std::env::var(var).ok())
}

fn first_env_key(
    vars: &[&'static str],
    read: impl Fn(&str) -> Option<String>,
) -> Option<(&'static str, String)> {
    vars.iter().find_map(|&var| {
        read(var)
            .map(|key| key.trim().to_owned())
            .filter(|key| !key.is_empty())
            .map(|key| (var, key))
    })
}

/// Suggest an unoccupied name for a new login profile.
pub(crate) fn fresh_login_profile_id(connections: &ConnectionsFile, prefix: &str) -> String {
    std::iter::once(format!("{prefix}-main"))
        .chain((2..).map(|suffix| format!("{prefix}-{suffix}")))
        .find(|id| {
            !connections.profiles.contains_key(id) && !connections.credentials.contains_key(id)
        })
        .unwrap_or_else(|| format!("{prefix}-main"))
}

/// Best-effort clear of any persisted runtime cooldown for `profile_id` after a
/// successful login or credential update. Never fails login when `cooldowns.json`
/// is absent or cannot be updated.
pub(crate) fn clear_profile_cooldown_best_effort(
    bindings: &ConnectionStoreBindings,
    profile_id: &str,
) {
    if let Err(error) = bindings.clear_runtime_cooldowns(&[profile_id.to_string()]) {
        tracing::warn!(
            profile = %profile_id,
            %error,
            "failed to clear persisted cooldown after login"
        );
    }
}

/// Persist a preset login through the Connection Service and Host credential store.
pub(crate) async fn save_preset_login(
    login: ApiKeyLoginPreset,
    requested_profile: Option<&str>,
    allow_overwrite: bool,
    api_key: &str,
) -> Result<(String, Option<String>)> {
    let bindings = SystemStorePaths::detect()?.connection_bindings()?;
    let (shell, connections) = connection_metadata_at(&bindings).await?;
    let preset = login.preset;
    let profile_id = match requested_profile {
        Some(id) => super::connection::validated_profile_id(id)?,
        None => fresh_login_profile_id(&connections, preset.as_str()),
    };
    let provider = LlmProvider::OpenAiChatCompletionsCompatible;
    let mut settings = login.settings()?;
    let existing = connections.profiles.get(&profile_id);
    if let Some(existing) = existing {
        anyhow::ensure!(
            allow_overwrite,
            "Profile `{profile_id}` already exists. Choose another profile ID."
        );
        anyhow::ensure!(
            existing.provider == provider
                && existing.settings.get("preset").map(String::as_str) == Some(preset.as_str()),
            "Profile `{profile_id}` does not belong to the `{}` login preset",
            preset.as_str()
        );
        settings.retain(|key, _| !existing.settings.contains_key(key));
    }

    let credential_id = secret_login_credential_id(&connections, &profile_id);
    let model = persist_profile(
        (shell, connections),
        &profile_id,
        provider,
        Some(&credential_id),
        Some(api_key),
        settings,
        true,
    )
    .await?;
    clear_profile_cooldown_best_effort(&bindings, &profile_id);
    Ok((profile_id, model))
}

// A new account stages its own key before metadata CAS, even if logins race on the name.
pub(crate) fn secret_login_credential_id(
    connections: &ConnectionsFile,
    profile_id: &str,
) -> String {
    connections
        .profiles
        .get(profile_id)
        .and_then(|profile| profile.credential_id.as_deref())
        .filter(|id| {
            connections
                .credentials
                .get(*id)
                .is_some_and(|credential| credential.kind == CredentialKind::SecretString)
                && !connections.profiles.iter().any(|(name, profile)| {
                    name != profile_id && profile.credential_id.as_deref() == Some(*id)
                })
        })
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("login-{}", uuid::Uuid::new_v4().simple()))
}

/// Atomically validate profile metadata, persist any Host secret, and commit
/// Connection Service metadata via `/mnt/connections/ctl` using optimistic CAS.
///
/// Returns the resolved non-empty default `model` for `profile_id`, if any.
pub(crate) async fn atomic_upsert_profile(
    profile_id: &str,
    provider: LlmProvider,
    credential_id: Option<&str>,
    secret: Option<&str>,
    overrides: BTreeMap<String, String>,
    set_default: bool,
) -> Result<Option<String>> {
    let bindings = SystemStorePaths::detect()?.connection_bindings()?;
    let model = persist_profile(
        connection_metadata_at(&bindings).await?,
        profile_id,
        provider,
        credential_id,
        secret,
        overrides,
        set_default,
    )
    .await?;
    clear_profile_cooldown_best_effort(&bindings, profile_id);
    Ok(model)
}

async fn connection_metadata() -> Result<(Shell, ConnectionsFile)> {
    let system = SystemStorePaths::detect()?;
    connection_metadata_at(&system.connection_bindings()?).await
}

pub(crate) async fn connection_metadata_at(
    bindings: &ConnectionStoreBindings,
) -> Result<(Shell, ConnectionsFile)> {
    let shell = open_connection_shell(bindings)?;
    let bytes = shell
        .cat("/mnt/connections/metadata")
        .await
        .map_err(|error| anyhow::anyhow!("read Connection Service metadata: {error}"))?;
    let connections =
        serde_json::from_slice(&bytes).context("decode Connection Service metadata")?;
    Ok((shell, connections))
}

pub(super) async fn persist_profile(
    metadata: (Shell, ConnectionsFile),
    profile_id: &str,
    provider: LlmProvider,
    credential_id: Option<&str>,
    secret: Option<&str>,
    overrides: BTreeMap<String, String>,
    set_default: bool,
) -> Result<Option<String>> {
    persist_profile_with(
        metadata,
        profile_id,
        provider,
        credential_id,
        secret,
        overrides,
        set_default,
        ProfileExtras::default(),
    )
    .await
}

/// Optional profile fields beyond provider settings (custom endpoints set both).
#[derive(Clone, Debug, Default)]
pub(crate) struct ProfileExtras {
    pub(crate) source: Option<String>,
    pub(crate) label: Option<String>,
}

#[expect(
    clippy::too_many_arguments,
    reason = "mirrors persist_profile plus optional extras"
)]
pub(crate) async fn persist_profile_with(
    (shell, mut connections): (Shell, ConnectionsFile),
    profile_id: &str,
    provider: LlmProvider,
    credential_id: Option<&str>,
    secret: Option<&str>,
    overrides: BTreeMap<String, String>,
    set_default: bool,
    extras: ProfileExtras,
) -> Result<Option<String>> {
    let expected = connections.fingerprint()?;
    let effective_model = prepare_profile(
        &mut connections,
        profile_id,
        provider,
        credential_id,
        secret,
        overrides,
        set_default,
    )?;
    if let Some(profile) = connections.profiles.get_mut(profile_id) {
        if let Some(source) = extras.source {
            profile.source = source;
        }
        if let Some(label) = extras.label.filter(|label| !label.trim().is_empty()) {
            profile.label = Some(label);
        }
    }

    // Write secret only after metadata validation succeeded, before ctl commit triggers reload.
    if let (Some(cred_id), Some(secret_value)) = (
        credential_id,
        secret.map(str::trim).filter(|value| !value.is_empty()),
    ) {
        let host = HostStorePaths::detect()?;
        SecretStore::from_directory(&host.credentials)?.save(cred_id, secret_value)?;
    }

    let command = serde_json::json!({
        "op": "replace_metadata",
        "expected": expected,
        "connections": connections,
    });
    shell
        .write(
            "/mnt/connections/ctl",
            &serde_json::to_vec(&command).context("encode Connection Service command")?,
        )
        .await
        .map_err(|error| anyhow::anyhow!("update Connection Service metadata: {error}"))?;
    Ok(effective_model)
}

fn prepare_profile(
    connections: &mut ConnectionsFile,
    profile_id: &str,
    provider: LlmProvider,
    credential_id: Option<&str>,
    secret: Option<&str>,
    overrides: BTreeMap<String, String>,
    set_default: bool,
) -> Result<Option<String>> {
    let descriptor = ConnectionsFile::profile_descriptor(provider);
    if let Some(cred_id) = credential_id {
        let preset = overrides
            .get("preset")
            .or_else(|| connections.profiles.get(profile_id)?.settings.get("preset"))
            .map(String::as_str);
        let expected_kind = match (provider, preset, secret.is_some()) {
            (LlmProvider::GoogleGeminiGenerateContent, _, true) => CredentialKind::SecretString,
            (
                LlmProvider::OpenAiChatCompletionsCompatible,
                Some("opencode_go" | "opencode_zen"),
                false,
            ) => CredentialKind::ManagedOauth,
            _ => descriptor.credential_kind,
        };
        if let Some(existing) = connections.credentials.get(cred_id) {
            anyhow::ensure!(
                existing.provider_family == provider,
                "Credential `{cred_id}` is already bound to provider `{}`",
                existing.provider_family.as_str()
            );
            anyhow::ensure!(
                existing.kind == expected_kind,
                "Credential `{cred_id}` uses kind `{}` but provider `{}` requires `{}`",
                existing.kind.as_str(),
                provider.as_str(),
                expected_kind.as_str()
            );
        } else {
            connections.credentials.insert(
                cred_id.to_string(),
                ConnectionCredential {
                    kind: expected_kind,
                    provider_family: provider,
                    label: format!("{} credential", descriptor.display_name),
                    backend: default_credential_backend(expected_kind).to_string(),
                },
            );
        }
    }

    let new_profile = !connections.profiles.contains_key(profile_id);
    let now = Utc::now();
    if let Some(existing) = connections.profiles.get_mut(profile_id) {
        anyhow::ensure!(
            existing.provider == provider,
            "Profile `{profile_id}` already exists for `{}`",
            existing.provider.as_str()
        );
        if let Some(cred_id) = credential_id {
            existing.credential_id = Some(cred_id.to_string());
        }
        let mut merged = existing.settings.clone();
        merged.extend(overrides);
        let normalized = normalize_profile_settings(provider, &merged);
        validate_profile_settings(provider, &normalized)?;
        existing.settings = normalized;
        existing.updated_at = now;
    } else {
        let settings = normalize_profile_settings(provider, &overrides);
        validate_profile_settings(provider, &settings)?;
        connections.profiles.insert(
            profile_id.to_string(),
            ConnectionProfile {
                provider,
                label: None,
                credential_id: credential_id.map(ToOwned::to_owned),
                created_at: now,
                updated_at: now,
                source: "managed".to_string(),
                settings,
            },
        );
    }

    if set_default
        || (new_profile && connections.default_profile.is_none() && provider.supports_generation())
    {
        connections.default_profile = Some(profile_id.to_string());
    }

    Ok(
        normalize_profile_settings(provider, &connections.profiles[profile_id].settings)
            .get("model")
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty()),
    )
}

/// Atomically persist Connection metadata/secrets and notify the running Host to reload callables.
#[allow(dead_code, reason = "called from foreground binary module")]
pub(crate) async fn atomic_upsert_profile_and_reload(
    paths: &HostEndpointPaths,
    profile_id: &str,
    provider: LlmProvider,
    credential_id: Option<&str>,
    secret: Option<&str>,
    overrides: BTreeMap<String, String>,
    set_default: bool,
) -> Result<Option<String>> {
    let model = atomic_upsert_profile(
        profile_id,
        provider,
        credential_id,
        secret,
        overrides,
        set_default,
    )
    .await?;
    HostCommandPlane::new(paths.clone())
        .reload_connections()
        .await?;
    Ok(model)
}

/// Return a currently valid Vertex AI access token from managed OAuth or fresh ADC, if available.
#[allow(dead_code, reason = "called from foreground binary module")]
pub(crate) async fn resolve_valid_vertex_token(managed_auth: &Path) -> Option<ResolvedGoogleToken> {
    resolve_vertex_access_token(Some(managed_auth)).await.ok()
}

/// Move any GCP project matching `preferred` to index 0 while preserving order of others.
pub(crate) fn prioritize_gcp_projects(
    mut projects: Vec<GcpProject>,
    preferred: Option<&str>,
) -> Vec<GcpProject> {
    let Some(preferred) = preferred.map(str::trim).filter(|id| !id.is_empty()) else {
        return projects;
    };
    if let Some(pos) = projects
        .iter()
        .position(|project| project.project_id == preferred)
        && pos > 0
    {
        let chosen = projects.remove(pos);
        projects.insert(0, chosen);
    }
    projects
}

/// Actionable user guidance when neither Google Desktop OAuth nor `gcloud` CLI is available.
pub(crate) fn vertex_auth_error_guidance() -> String {
    "No Google Desktop OAuth client (`ALAN_GOOGLE_OAUTH_CLIENT_ID`) or `gcloud` CLI found. \
     Install Google Cloud SDK and run `gcloud auth application-default login`, \
     set `ALAN_GOOGLE_OAUTH_CLIENT_ID`, or configure a Vertex AI Express API key via \
     `alan connection set-secret`."
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commandcode_prefers_the_canonical_environment_key_and_ignores_blank_values() {
        let login = ApiKeyLoginPreset::from_name("commandcode").unwrap();
        let read = |name: &str| match name {
            "COMMAND_CODE_API_KEY" => Some(" primary ".into()),
            "COMMANDCODE_API_KEY" => Some("alternate".into()),
            _ => None,
        };
        assert_eq!(
            login.read_env_key(read),
            Some(("COMMAND_CODE_API_KEY", "primary".into()))
        );
        assert_eq!(
            login.read_env_key(|var| {
                if var == "COMMAND_CODE_API_KEY" {
                    Some("  ".into())
                } else {
                    read(var)
                }
            }),
            Some(("COMMANDCODE_API_KEY", "alternate".into()))
        );
    }

    #[test]
    fn typesafe_profile_writes_keep_existing_chat_default_and_do_not_create_one() {
        let provider = LlmProvider::TypesafeEvaluation;
        let mut connections = ConnectionsFile::default();
        for default in [None, Some("chat-main".to_owned())] {
            connections.default_profile = default.clone();
            let model = prepare_profile(
                &mut connections,
                "typesafe-main",
                provider,
                Some("typesafe-key"),
                Some("test-key"),
                BTreeMap::from([
                    ("preset".into(), "typesafe".into()),
                    ("driver".into(), "decisions_native".into()),
                    (
                        "model".into(),
                        super::super::login_providers::TYPESAFE_MODEL.into(),
                    ),
                ]),
                false,
            )
            .unwrap();
            assert_eq!(model.as_deref(), Some("jev-1.13.0"));
            assert_eq!(connections.default_profile, default);
        }
    }

    #[test]
    fn managed_oauth_upsert_binds_the_scoped_credential_with_the_provider_kind() {
        let mut connections = ConnectionsFile::default();
        for (profile_id, credential_id, provider, kind, settings) in [
            (
                "chatgpt-work",
                "chatgpt-work",
                LlmProvider::Chatgpt,
                CredentialKind::ManagedOauth,
                BTreeMap::new(),
            ),
            (
                "vertex-work",
                "work-google",
                LlmProvider::GoogleGeminiGenerateContent,
                CredentialKind::AmbientCloudAuth,
                BTreeMap::from([("project_id".into(), "work-project".into())]),
            ),
        ] {
            prepare_profile(
                &mut connections,
                profile_id,
                provider,
                Some(credential_id),
                None,
                settings,
                true,
            )
            .unwrap();
            assert_eq!(
                connections.profiles[profile_id].credential_id.as_deref(),
                Some(credential_id)
            );
            assert_eq!(connections.credentials[credential_id].kind, kind);
        }

        prepare_profile(
            &mut connections,
            "vertex-express",
            LlmProvider::GoogleGeminiGenerateContent,
            Some("vertex-express"),
            Some("test-key"),
            BTreeMap::new(),
            true,
        )
        .unwrap();
        assert_eq!(
            connections.credentials["vertex-express"].kind,
            CredentialKind::SecretString
        );
    }

    #[test]
    fn prioritize_gcp_projects_moves_matching_project_first() {
        let projects = vec![
            GcpProject {
                project_id: "alpha-1".to_string(),
                name: "Alpha".to_string(),
                project_number: None,
                lifecycle_state: "ACTIVE".to_string(),
            },
            GcpProject {
                project_id: "workus-ai-473608".to_string(),
                name: "Workus".to_string(),
                project_number: None,
                lifecycle_state: "ACTIVE".to_string(),
            },
            GcpProject {
                project_id: "zeta-9".to_string(),
                name: "Zeta".to_string(),
                project_number: None,
                lifecycle_state: "ACTIVE".to_string(),
            },
        ];

        let prioritized = prioritize_gcp_projects(projects.clone(), Some(" workus-ai-473608 "));
        assert_eq!(
            prioritized
                .iter()
                .map(|p| p.project_id.as_str())
                .collect::<Vec<_>>(),
            vec!["workus-ai-473608", "alpha-1", "zeta-9"]
        );

        let unchanged = prioritize_gcp_projects(projects, Some("missing-proj"));
        assert_eq!(unchanged[0].project_id, "alpha-1");
    }
}

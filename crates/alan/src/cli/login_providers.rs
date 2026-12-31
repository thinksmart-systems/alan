//! Guided login for provider presets and the TypeSafe evaluation account.

use super::account::{set_routing_role, store::RoutingStore};
use super::connection::{
    ConnectionStores, display_identifier, prompt_secret_line, request_native, respond_native,
    validated_profile_id,
};
use super::connection_setup::{
    ApiKeyLoginPreset, clear_profile_cooldown_best_effort, connection_metadata_at, env_key,
    fresh_login_profile_id, persist_profile, save_preset_login, secret_login_credential_id,
};
use super::login::{login_oauth_credential_id, prompt_line, prompt_yes_no};
use alan_agent_engine::LlmProvider;
use alan_auth::commandcode::{
    CommandCodeBrowserLoginSuccess, CommandCodeLoginConfig, PendingCommandCodeBrowserLogin,
};
use alan_auth::opencode::{OpenCodeAuthConfig, OpenCodeAuthManager, PendingOpenCodeDeviceLogin};
use alan_os_host::{HostCommandPlane, HostStorePaths, SystemStorePaths};
use alan_service_manager::{
    ConnectionProfile, ConnectionStoreBindings, ConnectionsFile, CredentialKind,
};
use alan_shell::Shell;
use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::io::{self, IsTerminal};
use std::time::Duration;

pub(crate) const TYPESAFE_MODEL: &str = "jev-1.13.0";
pub(crate) const TYPESAFE_KEY_PROMPT: &str =
    "Enter your TypeSafe API key from https://console.typesafe.ai/keys.";

#[allow(dead_code, reason = "called from foreground binary module")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TypeSafeSystem1Action {
    Auto,
    KeepExisting,
    BindDirect,
    CreateFallbackPool {
        fallback_account: String,
        fallback_model: String,
    },
}

const COMPATIBLE_PROVIDER: LlmProvider = LlmProvider::OpenAiChatCompletionsCompatible;

pub(super) fn managed_opencode_preset(
    connections: &ConnectionsFile,
    profile_id: &str,
    profile: &ConnectionProfile,
) -> Result<Option<ApiKeyLoginPreset>> {
    if profile.provider != COMPATIBLE_PROVIDER || profile.credential_id.is_none() {
        return Ok(None);
    }
    let resolved = connections.resolve_profile(Some(profile_id))?;
    if resolved.credential_kind != CredentialKind::ManagedOauth {
        return Ok(None);
    }
    Ok(resolved
        .settings
        .get("preset")
        .and_then(|preset| ApiKeyLoginPreset::from_name(preset))
        .filter(|preset| preset.is_opencode()))
}

pub(super) async fn login_managed_opencode(
    stores: ConnectionStores,
    profile_id: &str,
    login: ApiKeyLoginPreset,
    open_browser: bool,
) -> Result<()> {
    let request_id = request_native(&stores, profile_id, "device_login").await?;
    // Keep the original audit namespace and installation guard across the browser round trip.
    let (_installation_access, shell, managed_auth) = stores.into_native_login();
    let result = async {
        let flow = OpenCodeLogin::prepare(
            login,
            Some(profile_id),
            true,
            OpenCodeAuthConfig::with_storage_path(managed_auth),
        )
        .await?;
        flow.reauthenticate(open_browser).await
    }
    .await;
    match result {
        Ok(credential_id) => {
            // Reloading a changed profile discards its pending native requests.
            respond_native(
                &shell,
                &request_id,
                Some(format!("host-managed-auth:{credential_id}")),
                "ready",
            )
            .await?;
            reload_selected_instance().await
        }
        Err(error) => {
            if let Err(response_error) = respond_native(&shell, &request_id, None, "failed").await {
                tracing::warn!(%response_error, "could not record failed OpenCode login");
            }
            Err(error)
        }
    }
}

pub(crate) async fn commandcode_browser_login(
    config: CommandCodeLoginConfig,
    open_browser: bool,
    report: impl FnOnce(&str, bool),
) -> Result<CommandCodeBrowserLoginSuccess> {
    let pending = PendingCommandCodeBrowserLogin::start(config).await?;
    let opened = open_browser && pending.open_browser().is_ok();
    report(pending.authorize_url(), opened);
    pending.wait_for_callback(Duration::from_secs(120)).await
}

/// One OpenCode device login with a fresh Host grant and a Connection metadata snapshot.
pub(crate) struct OpenCodeLogin {
    bindings: ConnectionStoreBindings,
    metadata: (Shell, ConnectionsFile),
    login: ApiKeyLoginPreset,
    profile: String,
    credential_id: String,
    pub(crate) manager: OpenCodeAuthManager,
}

impl OpenCodeLogin {
    pub(crate) async fn prepare(
        login: ApiKeyLoginPreset,
        requested_profile: Option<&str>,
        allow_overwrite: bool,
        config: OpenCodeAuthConfig,
    ) -> Result<Self> {
        Self::prepare_at(
            SystemStorePaths::detect()?.connection_bindings()?,
            login,
            requested_profile,
            allow_overwrite,
            config,
        )
        .await
    }

    async fn prepare_at(
        bindings: ConnectionStoreBindings,
        login: ApiKeyLoginPreset,
        requested_profile: Option<&str>,
        allow_overwrite: bool,
        config: OpenCodeAuthConfig,
    ) -> Result<Self> {
        let metadata = connection_metadata_at(&bindings).await?;
        anyhow::ensure!(login.is_opencode(), "Expected an OpenCode login preset");
        let connections = &metadata.1;
        let profile = match requested_profile {
            Some(id) => validated_profile_id(id)?,
            None => fresh_login_profile_id(connections, login.preset.as_str()),
        };
        let existing = connections.profiles.get(&profile);
        if let Some(existing) = existing {
            anyhow::ensure!(
                allow_overwrite,
                "Profile `{profile}` already exists. Choose another profile ID."
            );
            anyhow::ensure!(
                existing.settings.get("preset").map(String::as_str) == Some(login.preset.as_str()),
                "Profile `{profile}` does not belong to the `{}` login preset",
                login.preset.as_str()
            );
        }
        let credential_id = login_oauth_credential_id(existing, &profile, COMPATIBLE_PROVIDER)?;
        let manager = OpenCodeAuthManager::with_credential_id(config, &credential_id)?;
        Ok(Self {
            bindings,
            metadata,
            login,
            profile,
            credential_id,
            manager,
        })
    }

    /// Publish the completed grant through a single optimistic metadata commit.
    pub(crate) async fn save(self) -> Result<(String, Option<String>)> {
        self.save_with_default(true).await
    }

    async fn reauthenticate(self, open_browser: bool) -> Result<String> {
        authenticate_opencode_cli(&self.manager, open_browser).await?;
        let credential_id = self.credential_id.clone();
        self.save_with_default(false).await?;
        Ok(credential_id)
    }

    async fn save_with_default(self, set_default: bool) -> Result<(String, Option<String>)> {
        let mut settings = self.login.settings()?;
        if let Some(existing) = self.metadata.1.profiles.get(&self.profile) {
            settings.retain(|key, _| !existing.settings.contains_key(key));
        }
        let result = persist_profile(
            self.metadata,
            &self.profile,
            COMPATIBLE_PROVIDER,
            Some(&self.credential_id),
            None,
            settings,
            set_default,
        )
        .await;
        match result {
            Ok(model) => {
                clear_profile_cooldown_best_effort(&self.bindings, &self.profile);
                Ok((self.profile, model))
            }
            Err(error) => {
                // A write may report an error after the account reached disk.
                if let Ok(Some(connections)) = self
                    .bindings
                    .inspect()
                    .and_then(|store| store.read_metadata())
                    && !connections.profiles.values().any(|profile| {
                        profile.credential_id.as_deref() == Some(&self.credential_id)
                    })
                {
                    self.manager.logout().await.with_context(|| {
                        format!("{error:#}; could not discard the staged OpenCode grant")
                    })?;
                }
                Err(error)
            }
        }
    }
}

pub(crate) fn open_opencode_browser(pending: &PendingOpenCodeDeviceLogin) -> bool {
    alan_auth::browser::open_browser(&pending.verification_url).is_ok()
}

pub(super) async fn login_preset_command(
    login: ApiKeyLoginPreset,
    profile: Option<&str>,
    open_browser: bool,
) -> Result<()> {
    let profile_id = profile.map(validated_profile_id).transpose()?;
    let profile = profile_id.as_deref();
    let env = login.env_key();
    let interactive = interactive_login();
    let browser_label = login
        .browser_label()
        .filter(|_| interactive && (open_browser || login.is_opencode()));
    let selection = if let Some(label) = browser_label {
        if env.is_some() || login.is_opencode() {
            choose_login_method(
                login,
                label,
                env.as_ref().map(|(var, _)| *var),
                open_browser,
            )?
        } else {
            "browser"
        }
    } else if let Some((var, _)) = &env
        && (!interactive
            || prompt_yes_no(
                &format!("Detected {var} in environment. Import it? [Y/n]: "),
                true,
            )?)
    {
        "env"
    } else {
        "manual"
    };

    let result = match selection {
        "browser" if login.is_opencode() => {
            let host = HostStorePaths::detect()?;
            let flow = OpenCodeLogin::prepare(
                login,
                profile,
                profile.is_some(),
                OpenCodeAuthConfig::with_storage_path(host.managed_auth),
            )
            .await?;
            match authenticate_opencode_cli(&flow.manager, open_browser).await {
                Ok(()) => flow.save().await?,
                Err(error) => {
                    eprintln!("OpenCode browser sign-in failed ({error:#}).");
                    save_preset_login(
                        login,
                        profile,
                        profile.is_some(),
                        &prompt_preset_key(login, profile)?,
                    )
                    .await?
                }
            }
        }
        choice => {
            let api_key = match choice {
                "env" => env.context("Environment key is no longer set")?.1,
                "public" => "public".into(),
                "browser" => {
                    match commandcode_browser_login(
                        CommandCodeLoginConfig::default(),
                        true,
                        |url, _| {
                            println!("Open this URL in your browser:\n{url}");
                        },
                    )
                    .await
                    {
                        Ok(success) => success.api_key,
                        Err(_) => {
                            eprintln!("Command Code browser sign-in failed. Enter your API key.");
                            prompt_preset_key(login, profile)?
                        }
                    }
                }
                _ => prompt_preset_key(login, profile)?,
            };
            save_preset_login(login, profile, profile.is_some(), &api_key).await?
        }
    };
    if login.browser_label().is_some() {
        reload_selected_instance().await?;
    }
    let (profile_id, model) = result;
    super::account::billing::best_effort_post_login_quota_probe(&profile_id).await;
    println!(
        "Connected {} (provider={}, model={}) and set as default profile.",
        display_identifier(&profile_id),
        login.preset.as_str(),
        model.as_deref().unwrap_or("<default>")
    );
    Ok(())
}

async fn authenticate_opencode_cli(
    manager: &OpenCodeAuthManager,
    open_browser: bool,
) -> Result<()> {
    let pending = manager.start_device_login().await?;
    if open_browser && !open_opencode_browser(&pending) {
        eprintln!("Could not launch the browser automatically.");
    }
    println!(
        "Open this URL in your browser:\n{}\nConfirm code {} and pick a workspace.",
        pending.verification_url, pending.user_code
    );
    manager.poll_device_login(&pending).await?;
    Ok(())
}

fn interactive_login() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

fn choose_login_method(
    login: ApiKeyLoginPreset,
    browser_label: &str,
    env_var: Option<&str>,
    open_browser: bool,
) -> Result<&'static str> {
    let mut options = vec![(
        "browser",
        if open_browser {
            browser_label.to_string()
        } else {
            "Sign in with an OpenCode Console device code".into()
        },
    )];
    if let Some(var) = env_var {
        options.push(("env", format!("Use {var} from environment")));
    }
    if login.supports_public_key() {
        options.push(("public", "Use free public key".into()));
    }
    options.push(("manual", "Enter an API key manually".into()));

    println!("Choose how to sign in to {}:", login.label);
    for (index, (_, label)) in options.iter().enumerate() {
        println!("  {}) {label}", index + 1);
    }
    let answer = prompt_line("Choice [1]: ")?.context("No login method selected")?;
    let index = if answer.is_empty() {
        0
    } else {
        answer
            .parse::<usize>()?
            .checked_sub(1)
            .context("Invalid login choice")?
    };
    Ok(options.get(index).context("Invalid login choice")?.0)
}

fn prompt_preset_key(login: ApiKeyLoginPreset, profile: Option<&str>) -> Result<String> {
    if login.supports_public_key() {
        println!("Enter `public` to use OpenCode Zen's free models.");
    }
    prompt_secret_line(profile.unwrap_or(login.preset.as_str()))
}

pub(crate) async fn reload_selected_instance() -> Result<()> {
    if std::env::var_os(super::host::INSTANCE_RUNTIME_DIR_ENV).is_some() {
        HostCommandPlane::new(super::host::explicit_instance_paths()?)
            .reload_connections()
            .await?;
    }
    Ok(())
}

pub(crate) fn typesafe_env_key() -> Option<(&'static str, String)> {
    env_key(&["TYPESAFE_API_KEY", "TYPESAFE_AI_API_KEY"])
}

pub(crate) fn typesafe_system1_target(profile: &str) -> String {
    format!("accounts/{profile}/call/{TYPESAFE_MODEL}")
}

pub(crate) async fn save_typesafe_login(
    requested_profile: Option<&str>,
    allow_overwrite: bool,
    api_key: &str,
    bind_system1: Option<bool>,
) -> Result<(String, String)> {
    let action = match bind_system1 {
        Some(true) => TypeSafeSystem1Action::BindDirect,
        Some(false) => TypeSafeSystem1Action::KeepExisting,
        None => TypeSafeSystem1Action::Auto,
    };
    save_typesafe_login_with_action(requested_profile, allow_overwrite, api_key, action).await
}

#[allow(dead_code, reason = "called from foreground binary module")]
pub(crate) async fn save_typesafe_login_with_action(
    requested_profile: Option<&str>,
    allow_overwrite: bool,
    api_key: &str,
    action: TypeSafeSystem1Action,
) -> Result<(String, String)> {
    let store = RoutingStore::open()?;
    save_typesafe_at(&store, requested_profile, allow_overwrite, api_key, action).await
}

async fn save_typesafe_at(
    store: &RoutingStore,
    requested_profile: Option<&str>,
    allow_overwrite: bool,
    api_key: &str,
    action: TypeSafeSystem1Action,
) -> Result<(String, String)> {
    let metadata = connection_metadata_at(&store.bindings).await?;
    let connections = &metadata.1;
    let profile = match requested_profile {
        Some(id) => validated_profile_id(id)?,
        None => fresh_login_profile_id(connections, "typesafe"),
    };
    anyhow::ensure!(
        allow_overwrite || !connections.profiles.contains_key(&profile),
        "Profile `{profile}` already exists. Choose another profile ID."
    );
    let credential_id = secret_login_credential_id(connections, &profile);
    persist_profile(
        metadata,
        &profile,
        LlmProvider::TypesafeEvaluation,
        Some(&credential_id),
        Some(api_key),
        BTreeMap::from([
            ("preset".into(), "typesafe".into()),
            ("driver".into(), "decisions_native".into()),
            ("model".into(), TYPESAFE_MODEL.into()),
        ]),
        false,
    )
    .await?;
    clear_profile_cooldown_best_effort(&store.bindings, &profile);

    let message = apply_typesafe_system1_action(store, &profile, action)?;
    Ok((profile, message))
}

fn apply_typesafe_system1_action(
    store: &RoutingStore,
    profile: &str,
    action: TypeSafeSystem1Action,
) -> Result<String> {
    match action {
        TypeSafeSystem1Action::Auto => {
            if store.read_roles()?.system1.is_none() {
                set_routing_role(store, "system1", Some(&typesafe_system1_target(profile)))?;
                Ok("TypeSafe Jev connected and bound to system1.".into())
            } else {
                Ok("TypeSafe Jev connected.".into())
            }
        }
        TypeSafeSystem1Action::KeepExisting => Ok("TypeSafe Jev connected.".into()),
        TypeSafeSystem1Action::BindDirect => {
            set_routing_role(store, "system1", Some(&typesafe_system1_target(profile)))?;
            Ok("TypeSafe Jev connected and bound to system1.".into())
        }
        TypeSafeSystem1Action::CreateFallbackPool {
            fallback_account,
            fallback_model,
        } => {
            let pool_id = next_available_pool_id(store, "system1-fallback")?;
            store.create_pool(alan_service_manager::PoolFile {
                version: 1,
                id: pool_id.clone(),
                strategy: "calibrated_first".into(),
                candidates: vec![
                    alan_service_manager::PoolCandidate {
                        account: profile.to_string(),
                        model: TYPESAFE_MODEL.into(),
                        reasoning_effort: None,
                    },
                    alan_service_manager::PoolCandidate {
                        account: fallback_account,
                        model: fallback_model,
                        reasoning_effort: None,
                    },
                ],
                cross_model_fallback: true,
            })?;
            set_routing_role(store, "system1", Some(&format!("pools/{pool_id}")))?;
            Ok(format!(
                "TypeSafe Jev connected and bound to system1 via fallback pool `{pool_id}`."
            ))
        }
    }
}

fn next_available_pool_id(store: &RoutingStore, base: &str) -> Result<String> {
    if store.read_pool(base)?.is_none() {
        return Ok(base.to_string());
    }
    for suffix in 2..=1000 {
        let candidate = format!("{base}-{suffix}");
        if store.read_pool(&candidate)?.is_none() {
            return Ok(candidate);
        }
    }
    anyhow::bail!("Could not allocate a unique routing pool ID derived from `{base}`")
}

#[cfg(test)]
fn bind_typesafe_system1(
    store: &RoutingStore,
    profile: &str,
    bind_system1: Option<bool>,
) -> Result<bool> {
    let was_unbound = store.read_roles()?.system1.is_none();
    let action = match bind_system1 {
        Some(true) => TypeSafeSystem1Action::BindDirect,
        Some(false) => TypeSafeSystem1Action::KeepExisting,
        None => TypeSafeSystem1Action::Auto,
    };
    apply_typesafe_system1_action(store, profile, action)?;
    Ok(matches!(
        bind_system1,
        Some(true) | None if matches!(bind_system1, Some(true)) || was_unbound
    ))
}

pub(super) async fn login_typesafe_command(profile: Option<&str>) -> Result<()> {
    let profile_id = profile.map(validated_profile_id).transpose()?;
    let key = match typesafe_env_key() {
        Some((var, key))
            if !interactive_login()
                || prompt_yes_no(
                    &format!("Detected {var} in environment. Import it? [Y/n]: "),
                    true,
                )? =>
        {
            key
        }
        _ => {
            println!("{TYPESAFE_KEY_PROMPT}");
            prompt_secret_line(profile_id.as_deref().unwrap_or("typesafe"))?
        }
    };
    let bind_system1 = match RoutingStore::open()?.read_roles()?.system1 {
        Some(current) if interactive_login() => Some(prompt_yes_no(
            &format!(
                "Replace system1 binding ({}) with this TypeSafe Jev account? [y/N]: ",
                current.target
            ),
            false,
        )?),
        _ => None,
    };
    let (profile, message) =
        save_typesafe_login(profile_id.as_deref(), profile.is_some(), &key, bind_system1).await?;
    reload_selected_instance().await?;
    super::account::billing::best_effort_post_login_quota_probe(&profile).await;
    println!(
        "Connected {} (provider=typesafe, model={TYPESAFE_MODEL}). {message}",
        display_identifier(&profile)
    );
    Ok(())
}

#[cfg(test)]
#[path = "login_provider_tests.rs"]
mod tests;

//! Host-local interactive `/login` handler wired into the file-backed TUI.

use crate::cli::connection_setup::{
    ApiKeyLoginPreset, atomic_upsert_profile_and_reload, fresh_login_profile_id,
    load_connections_readonly, prioritize_gcp_projects, resolve_valid_vertex_token,
    save_preset_login,
};
use crate::cli::login::{login_oauth_credential_id, vertex_login_credential};
use alan_agent_engine::LlmProvider;
use alan_auth::google::{
    GoogleAuthConfig, GoogleAuthError, GoogleAuthManager, GoogleCredentialSource,
    ResolvedGoogleToken, gcloud_default_project, gcloud_is_available, list_active_gcp_projects,
    resolve_vertex_access_token, run_gcloud_adc_login_streaming,
};
use alan_auth::openrouter::{OpenRouterOAuthConfig, PendingOpenRouterBrowserLogin};
use alan_auth::{
    BrowserLoginOptions, ChatgptAuthConfig, ChatgptAuthManager, browser::open_browser,
};
use alan_os_host::{HostCommandPlane, HostEndpointPaths, HostStorePaths};
use alan_service_manager::{ConnectionsFile, sanitize_identifier};
use alan_tui::{
    LoginControl, LoginControlHandler, LoginInputField, LoginMethod, LoginProviderChoice,
    LoginResult, LoginSelectOption, LoginSubmission,
};
use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

/// Build the TUI `LoginControlHandler` bound to this Host's stores and command plane.
pub(super) fn build_login_control_handler(paths: HostEndpointPaths) -> LoginControlHandler {
    Arc::new(move |command| {
        let paths = paths.clone();
        Box::pin(async move {
            match command {
                LoginControl::ListProviders => list_providers().await,
                LoginControl::Submit(submission) => match submit_login(&paths, submission).await {
                    Ok(result) => Ok(result),
                    Err(error) => Ok(LoginResult::Failed {
                        message: format!("{error:#}"),
                    }),
                },
            }
        })
    })
}

async fn list_providers() -> Result<LoginResult> {
    Ok(LoginResult::Providers(provider_choices(
        &load_connections_readonly().await?,
    )))
}

fn provider_choices(connections: &ConnectionsFile) -> Vec<LoginProviderChoice> {
    let has = |provider: LlmProvider| {
        connections
            .profiles
            .values()
            .any(|p| p.provider == provider)
    };
    let suffix = |provider: LlmProvider, base: String| {
        if has(provider) {
            format!("{base} [configured]")
        } else {
            base
        }
    };

    let mut choices = vec![
        LoginProviderChoice {
            id: "chatgpt".to_string(),
            label: "ChatGPT (Sign in with ChatGPT)".to_string(),
            detail: suffix(
                LlmProvider::Chatgpt,
                "Browser OAuth (use your ChatGPT plan & credits)".to_string(),
            ),
            default_profile: fresh_login_profile_id(connections, "chatgpt"),
            method: LoginMethod::BrowserOrAuto,
        },
        LoginProviderChoice {
            id: "openrouter".to_string(),
            label: "OpenRouter".to_string(),
            detail: suffix(LlmProvider::OpenRouter, "PKCE Browser OAuth".to_string()),
            default_profile: "openrouter-main".to_string(),
            method: LoginMethod::BrowserOrAuto,
        },
        LoginProviderChoice {
            id: "vertex".to_string(),
            label: "Google Cloud Vertex AI".to_string(),
            detail: suffix(
                LlmProvider::GoogleGeminiGenerateContent,
                "Google OAuth / ADC + project picker".to_string(),
            ),
            default_profile: fresh_login_profile_id(connections, "vertex"),
            method: LoginMethod::CloudProject,
        },
        LoginProviderChoice {
            id: "openai".to_string(),
            label: "OpenAI".to_string(),
            detail: suffix(
                LlmProvider::OpenAiResponses,
                "API key (OPENAI_API_KEY)".to_string(),
            ),
            default_profile: "openai-main".to_string(),
            method: LoginMethod::ApiKey {
                allow_base_url: true,
            },
        },
    ];
    choices.extend(ApiKeyLoginPreset::ALL.map(|login| {
        let detail = if login.supports_public_key() {
            format!("API key ({}) or free public key", login.env_var)
        } else {
            format!("API key ({})", login.env_var)
        };
        LoginProviderChoice {
            id: login.preset.as_str().to_string(),
            label: login.label.to_string(),
            detail: if login.is_configured(connections) {
                format!("{detail} [configured]")
            } else {
                detail
            },
            default_profile: fresh_login_profile_id(connections, login.preset.as_str()),
            method: LoginMethod::ApiKey {
                allow_base_url: false,
            },
        }
    }));
    choices
}

async fn submit_login(paths: &HostEndpointPaths, sub: LoginSubmission) -> Result<LoginResult> {
    let provider = sub.provider_id.trim().to_ascii_lowercase();
    let profile_prefix = match provider.as_str() {
        "chatgpt" => Some("chatgpt"),
        "vertex" | "vertex_gemini" | "google_gemini_generate_content" | "gemini" => Some("vertex"),
        other => ApiKeyLoginPreset::from_name(other).map(|login| login.preset.as_str()),
    };
    if let Some(prefix) = profile_prefix
        && sub.profile_id.is_none()
    {
        return Ok(LoginResult::NeedsInput {
            field: LoginInputField::ProfileId,
            title: "Connection Profile".to_string(),
            prompt: "Choose a profile ID:".to_string(),
            masked: false,
            allow_empty: false,
            default_value: Some(fresh_login_profile_id(
                &load_connections_readonly().await?,
                prefix,
            )),
        });
    }
    match provider.as_str() {
        "chatgpt" => submit_chatgpt(paths, sub).await,
        "openrouter" => submit_openrouter(paths, sub).await,
        "vertex" | "vertex_gemini" | "google_gemini_generate_content" | "gemini" => {
            submit_vertex(paths, sub).await
        }
        "openai" | "openai_responses" => submit_openai(paths, sub).await,
        other => match ApiKeyLoginPreset::from_name(other) {
            Some(login) => submit_preset(paths, sub, login).await,
            None => Ok(LoginResult::Failed {
                message: format!("Unknown provider `{other}`"),
            }),
        },
    }
}

async fn submit_chatgpt(paths: &HostEndpointPaths, sub: LoginSubmission) -> Result<LoginResult> {
    let profile_id = normalized_profile_id(sub.profile_id.as_deref(), "chatgpt-main")?;
    let connections = load_connections_readonly().await?;
    let host_store = HostStorePaths::detect()?;
    let manager = chatgpt_login_manager(&connections, &profile_id, host_store)?;
    sub.progress.status("Starting Sign in with ChatGPT...");
    let server = manager.bind_browser_callback_server().await?;
    let pending = manager.begin_browser_login(BrowserLoginOptions::default())?;
    let opened = open_browser(&pending.auth_url).is_ok();
    sub.progress.browser_prompt(
        pending.auth_url.clone(),
        None,
        Some(if opened {
            "Complete Sign in with ChatGPT in your browser, then return here.".to_string()
        } else {
            "Open this URL in your browser to Sign in with ChatGPT.".to_string()
        }),
    );

    let mut receipt = manager
        .wait_for_browser_callback_on(&server, &pending)
        .await?;
    let result = manager
        .complete_browser_login(&pending, receipt.completion.clone())
        .await;
    let _ = manager
        .write_browser_login_result(&mut receipt.stream, result.as_ref())
        .await;
    let success = result?;

    let model = atomic_upsert_profile_and_reload(
        paths,
        &profile_id,
        LlmProvider::Chatgpt,
        Some(manager.credential_id()),
        None,
        BTreeMap::new(),
        true,
    )
    .await?;

    Ok(LoginResult::Connected {
        profile: profile_id,
        provider: LlmProvider::Chatgpt.as_str().to_string(),
        model,
        message: success.email.map(|email| format!("Signed in as {email}")),
    })
}

fn chatgpt_login_manager(
    connections: &ConnectionsFile,
    profile_id: &str,
    host_store: HostStorePaths,
) -> Result<ChatgptAuthManager> {
    let credential_id = login_oauth_credential_id(
        connections.profiles.get(profile_id),
        profile_id,
        LlmProvider::Chatgpt,
    )?;
    Ok(ChatgptAuthManager::with_credential_id(
        ChatgptAuthConfig::with_storage_path(host_store.managed_auth),
        credential_id,
    )?)
}

async fn submit_openrouter(paths: &HostEndpointPaths, sub: LoginSubmission) -> Result<LoginResult> {
    sub.progress
        .status("Starting OpenRouter PKCE browser sign-in...");
    let pending = PendingOpenRouterBrowserLogin::start(OpenRouterOAuthConfig::default()).await?;
    let opened = pending.open_browser().is_ok();
    sub.progress.browser_prompt(
        pending.authorize_url().to_string(),
        None,
        Some(if opened {
            "Authorize Alan in your browser; waiting on local callback...".to_string()
        } else {
            "Open this URL in your browser to authorize Alan with OpenRouter.".to_string()
        }),
    );

    let success = pending.wait_and_exchange(Duration::from_secs(300)).await?;
    let profile_id = normalized_profile_id(sub.profile_id.as_deref(), "openrouter-main")?;
    let model = atomic_upsert_profile_and_reload(
        paths,
        &profile_id,
        LlmProvider::OpenRouter,
        Some(&profile_id),
        Some(&success.api_key),
        BTreeMap::new(),
        true,
    )
    .await?;

    Ok(LoginResult::Connected {
        profile: profile_id,
        provider: LlmProvider::OpenRouter.as_str().to_string(),
        model,
        message: Some("OpenRouter connected via PKCE OAuth".to_string()),
    })
}

async fn submit_vertex(paths: &HostEndpointPaths, sub: LoginSubmission) -> Result<LoginResult> {
    let profile_id = normalized_profile_id(sub.profile_id.as_deref(), "vertex-main")?;

    if let Some(secret) = sub
        .secret
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        sub.progress.status("Saving Vertex AI Express API key...");
        let model = atomic_upsert_profile_and_reload(
            paths,
            &profile_id,
            LlmProvider::GoogleGeminiGenerateContent,
            Some(&profile_id),
            Some(secret),
            BTreeMap::new(),
            true,
        )
        .await?;
        return Ok(LoginResult::Connected {
            profile: profile_id,
            provider: LlmProvider::GoogleGeminiGenerateContent
                .as_str()
                .to_string(),
            model,
            message: Some("Vertex AI Express connected via API key".to_string()),
        });
    }

    let host_store = HostStorePaths::detect()?;
    let connections = load_connections_readonly().await?;
    let (credential_id, ambient_allowed) = vertex_login_credential(&connections, &profile_id)?;
    let manager = GoogleAuthManager::with_credential_id(
        GoogleAuthConfig::with_storage_path(host_store.managed_auth.clone()),
        &credential_id,
    )?;
    sub.progress
        .status("Checking Google Cloud Vertex AI credentials...");

    let existing = if ambient_allowed {
        resolve_valid_vertex_token(&host_store.managed_auth).await
    } else {
        manager.access_token().await.ok().map(managed_vertex_token)
    };
    let resolved = match existing {
        Some(token) => token,
        None => match manager.start_browser_login().await {
            Ok(pending) => {
                let opened = pending.open_browser().is_ok();
                sub.progress.browser_prompt(
                    pending.authorize_url().to_string(),
                    None,
                    Some(if opened {
                        "Sign in with Google Cloud in your browser...".to_string()
                    } else {
                        "Open this URL in your browser to sign in to Google Cloud.".to_string()
                    }),
                );
                pending.wait_and_exchange(Duration::from_secs(300)).await?;
                managed_vertex_token(manager.access_token().await?)
            }
            Err(GoogleAuthError::OAuthClientNotConfigured) => {
                if ambient_allowed && gcloud_is_available() {
                    sub.progress.status(
                            "Launching Google Cloud ADC sign-in (`gcloud auth application-default login`)...",
                        );
                    let progress = sub.progress.clone();
                    run_gcloud_adc_login_streaming(move |url| {
                        let _ = progress.browser_prompt(
                            url,
                            None,
                            Some(
                                "Complete Google Cloud sign-in in your browser, then return here."
                                    .to_string(),
                            ),
                        );
                    })
                    .await?;
                    resolve_vertex_access_token(Some(&host_store.managed_auth)).await?
                } else {
                    return Ok(LoginResult::NeedsInput {
                            field: LoginInputField::Secret,
                            title: "Vertex AI Express API Key".to_string(),
                            prompt: if ambient_allowed {
                                "Enter a Vertex AI Express API key, or run `gcloud auth application-default login` outside Alan."
                            } else {
                                "Google OAuth requires a Google Desktop OAuth client. Enter a Vertex AI Express API key."
                            }.to_string(),
                            masked: true,
                            allow_empty: false,
                            default_value: None,
                        });
                }
            }
            Err(err) => return Err(err.into()),
        },
    };

    let selected_project = sub
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .or_else(|| {
            sub.selection
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
        })
        .map(ToOwned::to_owned);

    let project_id = if let Some(project) = selected_project {
        project
    } else {
        sub.progress
            .status("Listing active Google Cloud projects...");
        let (projects_res, default_proj) = tokio::join!(
            list_active_gcp_projects(&resolved.access_token),
            gcloud_default_project(),
        );
        let projects =
            prioritize_gcp_projects(projects_res.unwrap_or_default(), default_proj.as_deref());
        if !projects.is_empty() {
            let options = projects
                .into_iter()
                .map(|p| {
                    let is_default = default_proj.as_deref() == Some(p.project_id.as_str());
                    LoginSelectOption {
                        id: p.project_id.clone(),
                        label: if p.name.is_empty() || p.name == p.project_id {
                            p.project_id
                        } else {
                            format!("{} ({})", p.name, p.project_id)
                        },
                        detail: is_default.then(|| "gcloud default".to_string()),
                    }
                })
                .collect();
            return Ok(LoginResult::NeedsSelection {
                title: "Select Google Cloud Project".to_string(),
                prompt: "Choose a GCP project for Vertex AI:".to_string(),
                options,
            });
        }
        return Ok(LoginResult::NeedsInput {
            field: LoginInputField::ProjectId,
            title: "Google Cloud Project ID".to_string(),
            prompt: "Enter your GCP project_id for Vertex AI:".to_string(),
            masked: false,
            allow_empty: false,
            default_value: default_proj,
        });
    };

    let overrides = BTreeMap::from([("project_id".to_string(), project_id.clone())]);
    let model = atomic_upsert_profile_and_reload(
        paths,
        &profile_id,
        LlmProvider::GoogleGeminiGenerateContent,
        vertex_credential_binding(resolved.source, &credential_id),
        None,
        overrides,
        true,
    )
    .await?;

    Ok(LoginResult::Connected {
        profile: profile_id,
        provider: LlmProvider::GoogleGeminiGenerateContent
            .as_str()
            .to_string(),
        model,
        message: Some(format!(
            "Vertex AI connected (project={project_id}, {})",
            resolved.source.label()
        )),
    })
}

fn managed_vertex_token(access_token: String) -> ResolvedGoogleToken {
    ResolvedGoogleToken {
        access_token,
        source: GoogleCredentialSource::ManagedOAuth,
    }
}

fn vertex_credential_binding(source: GoogleCredentialSource, id: &str) -> Option<&str> {
    (source == GoogleCredentialSource::ManagedOAuth).then_some(id)
}

async fn submit_preset(
    paths: &HostEndpointPaths,
    sub: LoginSubmission,
    login: ApiKeyLoginPreset,
) -> Result<LoginResult> {
    let env_key = login.env_key();
    let Some(api_key) = preset_api_key(login, &sub, env_key.as_deref())? else {
        return Ok(preset_key_prompt(
            login,
            env_key.is_some(),
            sub.selection.is_none(),
        ));
    };

    let (profile, model) =
        save_preset_login(login, sub.profile_id.as_deref(), false, api_key).await?;
    HostCommandPlane::new(paths.clone())
        .reload_connections()
        .await?;
    Ok(LoginResult::Connected {
        profile,
        provider: login.preset.as_str().to_string(),
        model,
        message: None,
    })
}

fn preset_api_key<'a>(
    login: ApiKeyLoginPreset,
    sub: &'a LoginSubmission,
    env_key: Option<&'a str>,
) -> Result<Option<&'a str>> {
    if let Some(secret) = sub
        .secret
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
    {
        return Ok(Some(secret));
    }
    match sub.selection.as_deref() {
        Some("env") => env_key
            .map(Some)
            .with_context(|| format!("{} is no longer set", login.env_var)),
        Some("public") if login.supports_public_key() => Ok(Some("public")),
        _ => Ok(None),
    }
}

fn preset_key_prompt(login: ApiKeyLoginPreset, has_env: bool, first_prompt: bool) -> LoginResult {
    if first_prompt && (has_env || login.supports_public_key()) {
        let mut options = Vec::new();
        if has_env {
            options.push(LoginSelectOption {
                id: "env".to_string(),
                label: format!("Use {} from environment", login.env_var),
                detail: None,
            });
        }
        if login.supports_public_key() {
            options.push(LoginSelectOption {
                id: "public".to_string(),
                label: "Use free public key".to_string(),
                detail: None,
            });
        }
        options.push(LoginSelectOption {
            id: "manual".to_string(),
            label: "Enter an API key manually".to_string(),
            detail: None,
        });
        return LoginResult::NeedsSelection {
            title: format!("{} Credentials", login.label),
            prompt: "Choose how to provide an API key:".to_string(),
            options,
        };
    }
    LoginResult::NeedsInput {
        field: LoginInputField::Secret,
        title: format!("{} API Key", login.label),
        prompt: "Enter your API key:".to_string(),
        masked: true,
        allow_empty: false,
        default_value: None,
    }
}

async fn submit_openai(paths: &HostEndpointPaths, sub: LoginSubmission) -> Result<LoginResult> {
    let env_key = std::env::var("OPENAI_API_KEY")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());

    let api_key = if let Some(secret) = sub
        .secret
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        secret.to_string()
    } else if sub.selection.as_deref() == Some("env") {
        env_key.context("OPENAI_API_KEY was unset before selection completed")?
    } else if env_key.is_some() && sub.selection.is_none() {
        return Ok(LoginResult::NeedsSelection {
            title: "OpenAI Credentials".to_string(),
            prompt: "OPENAI_API_KEY found in environment:".to_string(),
            options: vec![
                LoginSelectOption {
                    id: "env".to_string(),
                    label: "Use OPENAI_API_KEY from environment".to_string(),
                    detail: None,
                },
                LoginSelectOption {
                    id: "manual".to_string(),
                    label: "Enter an OpenAI API key manually".to_string(),
                    detail: None,
                },
            ],
        });
    } else {
        return Ok(LoginResult::NeedsInput {
            field: LoginInputField::Secret,
            title: "OpenAI API Key".to_string(),
            prompt: "Enter your OpenAI API key:".to_string(),
            masked: true,
            allow_empty: false,
            default_value: None,
        });
    };

    let profile_id = normalized_profile_id(sub.profile_id.as_deref(), "openai-main")?;

    let mut overrides = BTreeMap::new();
    if let Some(base_url) = sub
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        overrides.insert("base_url".to_string(), base_url.to_string());
    }

    let model = atomic_upsert_profile_and_reload(
        paths,
        &profile_id,
        LlmProvider::OpenAiResponses,
        Some(&profile_id),
        Some(&api_key),
        overrides,
        true,
    )
    .await?;

    Ok(LoginResult::Connected {
        profile: profile_id,
        provider: LlmProvider::OpenAiResponses.as_str().to_string(),
        model,
        message: Some("OpenAI connected".to_string()),
    })
}

fn normalized_profile_id(requested: Option<&str>, default_id: &str) -> Result<String> {
    let raw = requested
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or(default_id);
    sanitize_identifier(raw).ok_or_else(|| anyhow::anyhow!("Invalid profile id `{raw}`"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alan_tui::LoginProgressSender;

    fn preset_submission(login: ApiKeyLoginPreset) -> LoginSubmission {
        let (progress, _) = LoginProgressSender::channel();
        LoginSubmission {
            provider_id: login.preset.as_str().into(),
            profile_id: Some("work-profile".into()),
            secret: None,
            base_url: None,
            selection: None,
            selections: Vec::new(),
            auth_code: None,
            project_id: None,
            progress,
        }
    }

    #[tokio::test]
    async fn preset_login_choices_suggest_free_names_and_offer_env_and_manual_keys() {
        let temp = tempfile::tempdir_in("/tmp").unwrap();
        let paths = HostEndpointPaths::from_runtime_dir(temp.path()).unwrap();
        let mut connections = ConnectionsFile::default();
        for login in ApiKeyLoginPreset::ALL {
            let id = login.preset.as_str();
            for suffix in ["main", "2"] {
                connections.profiles.insert(
                    format!("{id}-{suffix}"),
                    alan_service_manager::ConnectionProfile {
                        provider: LlmProvider::OpenAiChatCompletionsCompatible,
                        label: None,
                        credential_id: None,
                        created_at: chrono::Utc::now(),
                        updated_at: chrono::Utc::now(),
                        source: "managed".into(),
                        settings: BTreeMap::from([("preset".into(), id.into())]),
                    },
                );
            }
        }

        let choices = provider_choices(&connections);
        for login in ApiKeyLoginPreset::ALL {
            let id = login.preset.as_str();
            let choice = choices.iter().find(|choice| choice.id == id).unwrap();
            assert_eq!(choice.default_profile, format!("{id}-3"));
            assert!(choice.detail.contains(login.env_var));
            assert!(choice.detail.contains("[configured]"));

            let LoginResult::NeedsSelection { options, .. } = preset_key_prompt(login, true, true)
            else {
                panic!("expected a credential picker for {id}");
            };
            assert!(options.iter().any(|option| option.id == "env"));
            assert!(options.iter().any(|option| option.id == "manual"));
            assert_eq!(
                options.iter().any(|option| option.id == "public"),
                id == "opencode_zen"
            );

            let mut sub = preset_submission(login);
            sub.selection = Some("env".into());
            assert_eq!(
                preset_api_key(login, &sub, Some("env-key")).unwrap(),
                Some("env-key")
            );
            assert!(preset_api_key(login, &sub, None).is_err());
            sub.selection = Some("manual".into());
            assert!(matches!(
                submit_login(&paths, sub.clone()).await.unwrap(),
                LoginResult::NeedsInput {
                    field: LoginInputField::Secret,
                    masked: true,
                    ..
                }
            ));
            sub.secret = Some("  manual-key  ".into());
            assert_eq!(
                preset_api_key(login, &sub, None).unwrap(),
                Some("manual-key")
            );
        }
    }

    #[test]
    fn opencode_zen_public_key_is_available_without_an_environment_key() {
        let login = ApiKeyLoginPreset::from_name("opencode_zen").unwrap();
        let LoginResult::NeedsSelection { options, .. } = preset_key_prompt(login, false, true)
        else {
            panic!("expected OpenCode Zen credential options");
        };
        assert_eq!(options[0].id, "public");
        let mut sub = preset_submission(login);
        sub.selection = Some(options[0].id.clone());
        assert_eq!(preset_api_key(login, &sub, None).unwrap(), Some("public"));
    }

    #[test]
    fn oauth_login_uses_the_scoped_manager_and_only_binds_managed_vertex_tokens() {
        let temp = tempfile::tempdir().unwrap();
        let connections = ConnectionsFile::default();
        let host = HostStorePaths::from_root(temp.path()).unwrap();
        let main = chatgpt_login_manager(&connections, "chatgpt-main", host.clone()).unwrap();
        let work = chatgpt_login_manager(&connections, "chatgpt-work", host).unwrap();
        assert_eq!(
            main.credential_id(),
            alan_auth::DEFAULT_CHATGPT_CREDENTIAL_ID
        );
        assert_eq!(work.credential_id(), "chatgpt-work");

        let (id, ambient_allowed) = vertex_login_credential(&connections, "vertex-work").unwrap();
        assert_eq!(id, "vertex-work");
        assert!(!ambient_allowed);
        assert_eq!(
            vertex_credential_binding(GoogleCredentialSource::ManagedOAuth, &id),
            Some(id.as_str())
        );
        assert_eq!(
            vertex_credential_binding(GoogleCredentialSource::AdcAuthorizedUser, &id),
            None
        );
        assert_eq!(
            vertex_credential_binding(GoogleCredentialSource::GcloudCli, &id),
            None
        );
    }
}

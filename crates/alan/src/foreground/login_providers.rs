//! Provider credential choices and browser progress for the foreground login handler.

use crate::cli::account::store::RoutingStore;
use crate::cli::connection_setup::{ApiKeyLoginPreset, fresh_login_profile_id, save_preset_login};
use crate::cli::login_providers::{
    OpenCodeLogin, TYPESAFE_KEY_PROMPT, TYPESAFE_MODEL, TypeSafeSystem1Action,
    commandcode_browser_login, open_opencode_browser, save_typesafe_login_with_action,
    typesafe_env_key, typesafe_system1_target,
};
use alan_auth::commandcode::CommandCodeLoginConfig;
use alan_auth::opencode::OpenCodeAuthConfig;
use alan_os_host::{HostCommandPlane, HostEndpointPaths, HostStorePaths};
use alan_service_manager::{ConnectionsFile, ProviderPreset};
use alan_tui::{
    LoginInputField, LoginMethod, LoginProviderChoice, LoginResult, LoginSelectOption,
    LoginSubmission,
};
use anyhow::{Context, Result};

pub(super) fn preset_provider_choice(
    connections: &ConnectionsFile,
    login: ApiKeyLoginPreset,
) -> LoginProviderChoice {
    let detail = match login.preset {
        ProviderPreset::CommandCode => "Browser login or API key",
        ProviderPreset::OpenCodeGo => "Browser OAuth or API key",
        ProviderPreset::OpenCodeZen => "Browser OAuth, API key, or free key",
        _ => "API key (DEEPSEEK_API_KEY)",
    };
    LoginProviderChoice {
        id: login.preset.as_str().into(),
        label: login.label.into(),
        detail: if login.is_configured(connections) {
            format!("{detail} [configured]")
        } else {
            detail.into()
        },
        default_profile: fresh_login_profile_id(connections, login.preset.as_str()),
        method: if login.browser_label().is_some() {
            LoginMethod::BrowserOrAuto
        } else {
            LoginMethod::ApiKey {
                allow_base_url: false,
            }
        },
    }
}

pub(super) async fn submit_preset(
    paths: &HostEndpointPaths,
    sub: LoginSubmission,
    login: ApiKeyLoginPreset,
) -> Result<LoginResult> {
    let env = login.env_key();
    let env_var = env.as_ref().map(|(var, _)| *var);
    let requested_profile = sub.profile_id.as_deref();
    let key = match (entered_key(&sub), sub.selection.as_deref()) {
        (Some(key), _) => key.to_owned(),
        (_, Some("env")) => {
            env.with_context(|| format!("{} is no longer set", login.env_var))?
                .1
        }
        (_, Some("public")) if login.supports_public_key() => "public".into(),
        (_, Some("browser")) if login.is_opencode() => {
            let host = HostStorePaths::detect()?;
            let flow = OpenCodeLogin::prepare(
                login,
                requested_profile,
                requested_profile.is_some(),
                OpenCodeAuthConfig::with_storage_path(host.managed_auth),
            )
            .await?;
            if let Err(error) = authenticate_opencode(&flow, &sub).await {
                return Ok(preset_selection(
                    login,
                    env_var,
                    Some("Retry OpenCode Console sign-in in browser"),
                    &format!(
                        "OpenCode sign-in failed ({error:#}). Retry or choose an API key option."
                    ),
                ));
            }
            let (profile, model) = flow.save().await?;
            return finish_preset(paths, login, profile, model).await;
        }
        (_, Some("browser")) if login.preset == ProviderPreset::CommandCode => {
            let result = commandcode_browser_login(
                CommandCodeLoginConfig::default(),
                true,
                |url, opened| {
                    let hint = if opened {
                        "Finish signing in to Command Code in your browser."
                    } else {
                        "Open this URL to sign in to Command Code."
                    };
                    sub.progress.browser_prompt(url, None, Some(hint.into()));
                },
            )
            .await;
            match result {
                Ok(success) => success.api_key,
                Err(error) => {
                    return Ok(preset_selection(
                        login,
                        env_var,
                        Some("Retry Command Code sign-in in browser"),
                        &format!(
                            "Command Code sign-in failed ({error:#}). Retry or choose an API key option."
                        ),
                    ));
                }
            }
        }
        (_, None) if login.browser_label().is_some() || env_var.is_some() => {
            return Ok(preset_selection(
                login,
                env_var,
                login.browser_label(),
                "Choose how to sign in:",
            ));
        }
        _ => return Ok(secret_prompt(login.label, "Enter your API key:")),
    };

    let (profile, model) = save_preset_login(login, requested_profile, false, &key).await?;
    finish_preset(paths, login, profile, model).await
}

async fn authenticate_opencode(flow: &OpenCodeLogin, sub: &LoginSubmission) -> Result<()> {
    sub.progress
        .status("Starting OpenCode Console device sign-in...");
    let pending = flow.manager.start_device_login().await?;
    open_opencode_browser(&pending);
    sub.progress.browser_prompt(
        pending.verification_url.clone(),
        Some(pending.user_code.clone()),
        Some("Confirm this code and pick a workspace in your browser.".into()),
    );
    flow.manager.poll_device_login(&pending).await?;
    Ok(())
}

async fn finish_preset(
    paths: &HostEndpointPaths,
    login: ApiKeyLoginPreset,
    profile: String,
    model: Option<String>,
) -> Result<LoginResult> {
    HostCommandPlane::new(paths.clone())
        .reload_connections()
        .await?;
    Ok(LoginResult::Connected {
        profile,
        provider: login.preset.as_str().into(),
        model,
        message: None,
    })
}

fn preset_selection(
    login: ApiKeyLoginPreset,
    env_var: Option<&str>,
    browser_label: Option<&str>,
    prompt: &str,
) -> LoginResult {
    let mut options = Vec::new();
    if let Some(label) = browser_label {
        options.push(option("browser", label));
    }
    if let Some(var) = env_var {
        options.push(option("env", &format!("Use {var} from environment")));
    }
    if login.supports_public_key() {
        options.push(option("public", "Use free public key"));
    }
    options.push(option("manual", "Enter an API key manually"));
    LoginResult::NeedsSelection {
        title: format!("{} Credentials", login.label),
        prompt: prompt.into(),
        options,
    }
}

fn entered_key(sub: &LoginSubmission) -> Option<&str> {
    sub.secret
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
}

fn secret_prompt(provider: &str, prompt: &str) -> LoginResult {
    LoginResult::NeedsInput {
        field: LoginInputField::Secret,
        title: format!("{provider} API Key"),
        prompt: prompt.into(),
        masked: true,
        allow_empty: false,
        default_value: None,
    }
}

fn option(id: &str, label: &str) -> LoginSelectOption {
    LoginSelectOption {
        id: id.into(),
        label: label.into(),
        detail: None,
    }
}

pub(super) async fn submit_typesafe(
    paths: &HostEndpointPaths,
    sub: LoginSubmission,
) -> Result<LoginResult> {
    let env = typesafe_env_key();
    let selection = sub.selection.as_deref();
    let key = if let Some(key) = entered_key(&sub) {
        key.to_owned()
    } else if selection == Some("env") || sub.selections.iter().any(|id| id == "env") {
        env.context("TypeSafe API key is no longer set")?.1
    } else if let Some((var, _)) = env
        && selection.is_none()
    {
        return Ok(LoginResult::NeedsSelection {
            title: "TypeSafe Credentials".into(),
            prompt: "Choose how to provide a TypeSafe API key:".into(),
            options: vec![
                option("env", &format!("Use {var} from environment")),
                option("manual", "Enter an API key manually"),
            ],
        });
    } else {
        return Ok(secret_prompt("TypeSafe", TYPESAFE_KEY_PROMPT));
    };

    let profile = sub
        .profile_id
        .as_deref()
        .context("TypeSafe profile ID is missing")?;
    let profile = alan_service_manager::sanitize_identifier(profile)
        .context("Invalid TypeSafe profile ID")?;
    let current = RoutingStore::open()?
        .read_roles()?
        .system1
        .map(|binding| binding.target);
    let action = match selection {
        Some("bind-system1") => TypeSafeSystem1Action::BindDirect,
        Some("keep-system1") => TypeSafeSystem1Action::KeepExisting,
        Some("pool-system1") => {
            if let Some((fallback_account, fallback_model)) =
                current.as_deref().and_then(parse_account_call_target)
            {
                TypeSafeSystem1Action::CreateFallbackPool {
                    fallback_account,
                    fallback_model,
                }
            } else {
                TypeSafeSystem1Action::BindDirect
            }
        }
        _ => {
            if let Some(prompt_result) = typesafe_system1_selection(&profile, current.as_deref()) {
                return Ok(prompt_result);
            }
            TypeSafeSystem1Action::Auto
        }
    };
    let (profile, message) =
        save_typesafe_login_with_action(Some(&profile), false, &key, action).await?;
    HostCommandPlane::new(paths.clone())
        .reload_connections()
        .await?;
    Ok(LoginResult::Connected {
        profile,
        provider: "typesafe".into(),
        model: Some(TYPESAFE_MODEL.into()),
        message: Some(message),
    })
}

fn typesafe_system1_selection(profile: &str, current: Option<&str>) -> Option<LoginResult> {
    let current = current?;
    let mut options = vec![
        option("keep-system1", &format!("Keep {current}")),
        option("bind-system1", "Bind system1 to this TypeSafe account"),
    ];
    if let Some((account, model)) = parse_account_call_target(current) {
        options.push(option(
            "pool-system1",
            &format!("Create calibrated_first fallback pool (TypeSafe -> {account}/{model})"),
        ));
    }
    Some(LoginResult::NeedsSelection {
        title: "System 1 Routing".into(),
        prompt: format!("Use {} for system1?", typesafe_system1_target(profile)),
        options,
    })
}

fn parse_account_call_target(target: &str) -> Option<(String, String)> {
    let (account, encoded_model) = target.strip_prefix("accounts/")?.split_once("/call/")?;
    if account.is_empty() || account.contains('/') || encoded_model.is_empty() {
        return None;
    }
    let model = if encoded_model.contains('/') {
        encoded_model.to_owned()
    } else {
        decode_callable_model(encoded_model)
    };
    (!model.is_empty()).then(|| (account.to_owned(), model))
}

fn decode_callable_model(mut component: &str) -> String {
    let mut model = String::with_capacity(component.len());
    while let Some(index) = component.find('%') {
        let (literal, escape) = component.split_at(index);
        model.push_str(literal);
        let (ch, len) = match escape.as_bytes() {
            [b'%', b'2', b'F' | b'f', ..] => ('/', 3),
            [b'%', b'2', b'5', ..] => ('%', 3),
            _ => ('%', 1),
        };
        model.push(ch);
        component = &escape[len..];
    }
    model.push_str(component);
    model
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_presets_offer_their_supported_credential_choices_in_order() {
        let connections = ConnectionsFile::default();
        for (preset, env, detail, ids) in [
            (
                "commandcode",
                "COMMAND_CODE_API_KEY",
                "Browser login or API key",
                &["browser", "env", "manual"][..],
            ),
            (
                "commandcode",
                "COMMANDCODE_API_KEY",
                "Browser login or API key",
                &["browser", "env", "manual"][..],
            ),
            (
                "opencode_go",
                "OPENCODE_API_KEY",
                "Browser OAuth or API key",
                &["browser", "env", "manual"][..],
            ),
            (
                "opencode_zen",
                "OPENCODE_API_KEY",
                "Browser OAuth, API key, or free key",
                &["browser", "env", "public", "manual"][..],
            ),
        ] {
            let login = ApiKeyLoginPreset::from_name(preset).unwrap();
            let provider = preset_provider_choice(&connections, login);
            assert_eq!(provider.detail, detail);
            assert_eq!(provider.default_profile, format!("{preset}-main"));
            assert!(matches!(provider.method, LoginMethod::BrowserOrAuto));

            let LoginResult::NeedsSelection { options, .. } =
                preset_selection(login, Some(env), login.browser_label(), "")
            else {
                panic!("expected login selection for {preset}");
            };
            assert_eq!(
                options.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(),
                ids
            );
            assert_eq!(options[0].label, login.browser_label().unwrap());
            assert_eq!(options[1].label, format!("Use {env} from environment"));
        }
    }

    #[test]
    fn opencode_zen_offers_its_public_key_without_an_environment_key() {
        let login = ApiKeyLoginPreset::from_name("opencode_zen").unwrap();
        let LoginResult::NeedsSelection { options, .. } =
            preset_selection(login, None, login.browser_label(), "")
        else {
            panic!("expected login selection");
        };
        assert_eq!(
            options.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(),
            ["browser", "public", "manual"]
        );
        assert_eq!(options[1].label, "Use free public key");
    }

    #[test]
    fn typesafe_system1_selection_offers_fallback_pool_when_bound_to_account() {
        let LoginResult::NeedsSelection { options, .. } = typesafe_system1_selection(
            "typesafe-main",
            Some("accounts/openrouter-main/call/openai%2Fgpt-4o-mini"),
        )
        .unwrap() else {
            panic!("expected NeedsSelection");
        };
        assert_eq!(
            options.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(),
            ["keep-system1", "bind-system1", "pool-system1"]
        );
        assert!(
            options[2]
                .label
                .contains("openrouter-main/openai/gpt-4o-mini")
        );

        let LoginResult::NeedsSelection {
            options: pool_options,
            ..
        } = typesafe_system1_selection("typesafe-main", Some("pools/coding")).unwrap()
        else {
            panic!("expected NeedsSelection");
        };
        assert_eq!(
            pool_options
                .iter()
                .map(|o| o.id.as_str())
                .collect::<Vec<_>>(),
            ["keep-system1", "bind-system1"]
        );
    }
}

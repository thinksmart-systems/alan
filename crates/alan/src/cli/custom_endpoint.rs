//! Custom API endpoint connections: `alan account add custom`, `alan login custom`,
//! and the TUI `/login` custom flow share this module.
//!
//! A custom endpoint is a built-in wire protocol (OpenAI Chat / Responses, Anthropic
//! Messages, Gemini generateContent) pointed at a user-chosen `base_url`. Secrets only
//! travel through stdin, masked prompts, or the Host `SecretStore`; extra headers may
//! never carry credentials.

use super::connection::{display_identifier, prompt_secret_input, validated_profile_id};
use super::connection_setup::{
    ProfileExtras, connection_metadata_at, fresh_login_profile_id, persist_profile_with,
    secret_login_credential_id,
};
use super::login::prompt_line;
use alan_agent_engine::LlmProvider;
use alan_service_manager::provider_packages::{
    AUTH_MODE_NONE, AUTH_MODE_SETTING_KEY, CUSTOM_HEADERS_SETTING_KEY, format_custom_headers,
    is_loopback_base_url, profile_allows_no_auth, protocol_to_llm_provider,
    validate_custom_headers,
};
use alan_service_manager::{ConnectionProfile, ConnectionsFile};
use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::io::{self, IsTerminal, Read};
use std::time::Duration;

/// Wire protocols offered for custom endpoints: `(id, label)`.
pub(crate) const PROTOCOLS: [(&str, &str); 4] = [
    ("openai_chat", "OpenAI Chat Completions"),
    ("openai_responses", "OpenAI Responses"),
    ("anthropic_messages", "Anthropic Messages"),
    ("gemini_generate_content", "Gemini generateContent"),
];

/// Resolve a protocol name to its provider adapter and canonical driver id.
pub(crate) fn parse_protocol(raw: &str) -> Result<(LlmProvider, &'static str)> {
    let provider = protocol_to_llm_provider(raw).with_context(|| {
        format!(
            "unsupported protocol `{raw}`; use one of: {}",
            PROTOCOLS.map(|(id, _)| id).join(", ")
        )
    })?;
    let driver = match provider {
        LlmProvider::OpenAiChatCompletionsCompatible => "openai_chat",
        LlmProvider::OpenAiResponses => "openai_responses",
        LlmProvider::AnthropicMessages => "anthropic_messages",
        LlmProvider::GoogleGeminiGenerateContent => "gemini_generate_content",
        other => anyhow::bail!(
            "protocol `{raw}` ({}) cannot back a custom endpoint",
            other.as_str()
        ),
    };
    Ok((provider, driver))
}

/// Parse repeatable `--header Key:Value` arguments. Auth headers are rejected.
pub(crate) fn parse_header_args(args: &[String]) -> Result<BTreeMap<String, String>> {
    let mut headers = BTreeMap::new();
    for arg in args {
        let (name, value) = arg
            .split_once(':')
            .with_context(|| format!("header must use Key:Value: `{arg}`"))?;
        headers.insert(name.trim().to_string(), value.trim().to_string());
    }
    validate_custom_headers(&headers)?;
    Ok(headers)
}

/// Parse a comma-separated `Key:Value, Key2:Value2` line (blank means none).
pub(crate) fn parse_header_list(line: &str) -> Result<BTreeMap<String, String>> {
    let args: Vec<String> = line
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    parse_header_args(&args)
}

/// Validate a base URL and return its trimmed form without a trailing slash.
pub(crate) fn normalize_base_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let url = reqwest::Url::parse(trimmed).context("invalid provider base_url")?;
    anyhow::ensure!(
        matches!(url.scheme(), "http" | "https") && url.has_host(),
        "provider base_url must be an http(s) URL with a host"
    );
    anyhow::ensure!(
        url.username().is_empty() && url.password().is_none(),
        "provider base_url must not contain credentials"
    );
    Ok(trimmed.to_string())
}

/// Endpoint for display: no userinfo, query, or fragment.
fn display_endpoint(raw: &str) -> Option<String> {
    let mut url = reqwest::Url::parse(raw).ok()?;
    url.set_username("").ok()?;
    url.set_password(None).ok()?;
    url.set_query(None);
    url.set_fragment(None);
    Some(url.as_str().trim_end_matches('/').to_string())
}

/// Warning for plaintext `http://` endpoints that are not loopback.
pub(crate) fn insecure_http_warning(base_url: &str) -> Option<String> {
    (base_url.trim().to_ascii_lowercase().starts_with("http://") && !is_loopback_base_url(base_url))
        .then(|| {
            format!(
                "warning: {base_url} is not loopback and uses plain http://; API keys and prompts travel unencrypted."
            )
        })
}

/// Account id derived from the endpoint host (`api.example.com` -> `api-example-com`,
/// `http://localhost:11434` -> `localhost-11434`).
pub(crate) fn host_derived_id(base_url: &str) -> String {
    let derived = reqwest::Url::parse(base_url.trim())
        .ok()
        .and_then(|url| {
            let host = url.host_str()?.trim_matches(['[', ']']).to_string();
            Some(match url.port() {
                Some(port) => format!("{host}-{port}"),
                None => host,
            })
        })
        .map(|raw| {
            raw.to_ascii_lowercase()
                .split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("-")
        })
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| "custom".to_string());
    validated_profile_id(&derived).unwrap_or_else(|_| "custom".to_string())
}

/// Pick an unoccupied account id: the host-derived id, else a numbered variant.
pub(crate) fn available_profile_id(connections: &ConnectionsFile, base_url: &str) -> String {
    let derived = host_derived_id(base_url);
    if connections.profiles.contains_key(&derived) || connections.credentials.contains_key(&derived)
    {
        fresh_login_profile_id(connections, &derived)
    } else {
        derived
    }
}

/// A validated custom endpoint ready to persist.
#[derive(Clone, Debug)]
pub(crate) struct CustomEndpoint {
    pub(crate) provider: LlmProvider,
    pub(crate) driver: &'static str,
    pub(crate) base_url: String,
    pub(crate) model: String,
    pub(crate) headers: BTreeMap<String, String>,
    pub(crate) no_auth: bool,
}

impl CustomEndpoint {
    pub(crate) fn new(
        protocol: &str,
        base_url: &str,
        model: &str,
        headers: BTreeMap<String, String>,
        no_auth: bool,
    ) -> Result<Self> {
        let (provider, driver) = parse_protocol(protocol)?;
        let base_url = normalize_base_url(base_url)?;
        let model = model.trim().to_string();
        anyhow::ensure!(!model.is_empty(), "model must not be empty");
        validate_custom_headers(&headers)?;
        let endpoint = Self {
            provider,
            driver,
            base_url,
            model,
            headers,
            no_auth,
        };
        // Same validation the Connection Service applies on commit (query secrets, drivers, ...).
        alan_service_manager::validate_profile_settings(
            provider,
            &alan_service_manager::normalize_profile_settings(provider, &endpoint.settings()?),
        )?;
        anyhow::ensure!(
            !no_auth || profile_allows_no_auth(provider, &endpoint.settings()?),
            "`--no-auth` is only supported for the openai_chat and openai_responses protocols"
        );
        Ok(endpoint)
    }

    /// Profile settings: `driver`, `base_url`, `model`, optional `auth_mode`/`custom_headers`.
    pub(crate) fn settings(&self) -> Result<BTreeMap<String, String>> {
        let mut settings = BTreeMap::from([
            ("driver".to_string(), self.driver.to_string()),
            ("base_url".to_string(), self.base_url.clone()),
            ("model".to_string(), self.model.clone()),
        ]);
        if self.no_auth {
            settings.insert(AUTH_MODE_SETTING_KEY.into(), AUTH_MODE_NONE.into());
        }
        if !self.headers.is_empty() {
            settings.insert(
                CUSTOM_HEADERS_SETTING_KEY.into(),
                format_custom_headers(&self.headers)?,
            );
        }
        Ok(settings)
    }

    /// Whether this endpoint may be saved without any API key.
    pub(crate) fn may_omit_key(&self) -> bool {
        self.settings()
            .map(|settings| profile_allows_no_auth(self.provider, &settings))
            .unwrap_or(false)
    }
}

/// Persist a custom endpoint account. `secret = None` stores no credential.
/// Returns `(account_id, model)`.
pub(crate) async fn save_custom_endpoint(
    endpoint: &CustomEndpoint,
    requested_id: Option<&str>,
    label: Option<String>,
    secret: Option<&str>,
    set_default: bool,
) -> Result<(String, Option<String>)> {
    let system = alan_os_host::SystemStorePaths::detect()?;
    let metadata = connection_metadata_at(&system.connection_bindings()?).await?;
    let connections = &metadata.1;
    let account = match requested_id {
        Some(id) => {
            let id = validated_profile_id(id)?;
            anyhow::ensure!(
                !connections.profiles.contains_key(&id),
                "Account `{id}` already exists. Choose another --account id."
            );
            id
        }
        None => available_profile_id(connections, &endpoint.base_url),
    };
    let secret = secret.map(str::trim).filter(|value| !value.is_empty());
    let credential_id = secret.map(|_| secret_login_credential_id(connections, &account));
    let model = persist_profile_with(
        metadata,
        &account,
        endpoint.provider,
        credential_id.as_deref(),
        secret,
        endpoint.settings()?,
        set_default,
        ProfileExtras {
            source: Some("custom".into()),
            label,
        },
    )
    .await?;
    Ok((account, model))
}

/// Read an API key from stdin (`--api-key-stdin`): first line, trimmed.
pub(super) fn read_stdin_secret() -> Result<String> {
    let mut input = String::new();
    io::stdin()
        .lock()
        .read_to_string(&mut input)
        .context("read API key from stdin")?;
    Ok(input.lines().next().unwrap_or_default().trim().to_string())
}

/// Inputs of `alan account add custom`.
pub(crate) struct AccountAddCustom {
    pub(crate) protocol: Option<String>,
    pub(crate) base_url: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) account: Option<String>,
    pub(crate) label: Option<String>,
    pub(crate) headers: Vec<String>,
    pub(crate) api_key_stdin: bool,
    pub(crate) no_auth: bool,
    pub(crate) make_default: bool,
}

/// Decide how the API key is obtained. Never reads a key from argv.
fn resolve_secret(endpoint: &CustomEndpoint, request: &AccountAddCustom) -> Result<Option<String>> {
    if request.no_auth {
        return Ok(None);
    }
    let key = if request.api_key_stdin {
        read_stdin_secret()?
    } else if endpoint.may_omit_key() && is_loopback_base_url(&endpoint.base_url) {
        String::new()
    } else if io::stdin().is_terminal() {
        prompt_secret_input("API key: ")?
    } else {
        anyhow::bail!("an API key is required: pass --api-key-stdin or --no-auth")
    };
    if key.is_empty() {
        anyhow::ensure!(
            endpoint.may_omit_key(),
            "an API key is required for this endpoint"
        );
        return Ok(None);
    }
    Ok(Some(key))
}

/// Execute `alan account add custom ...`.
pub(crate) async fn run_account_add_custom(request: AccountAddCustom) -> Result<()> {
    let protocol = request
        .protocol
        .as_deref()
        .context("--protocol is required for `alan account add custom`")?;
    let base_url = request
        .base_url
        .as_deref()
        .context("--base-url is required for `alan account add custom`")?;
    let model = request
        .model
        .as_deref()
        .context("--model is required for `alan account add custom`")?;
    anyhow::ensure!(
        !(request.no_auth && request.api_key_stdin),
        "--no-auth and --api-key-stdin are mutually exclusive"
    );
    let endpoint = CustomEndpoint::new(
        protocol,
        base_url,
        model,
        parse_header_args(&request.headers)?,
        request.no_auth,
    )?;
    if let Some(warning) = insecure_http_warning(&endpoint.base_url) {
        eprintln!("{warning}");
    }
    let secret = resolve_secret(&endpoint, &request)?;
    let (account, model) = save_custom_endpoint(
        &endpoint,
        request.account.as_deref(),
        request.label,
        secret.as_deref(),
        request.make_default,
    )
    .await?;
    if secret.is_some() {
        super::account::billing::best_effort_post_login_quota_probe(&account).await;
    }
    println!(
        "Created custom endpoint account {} (driver={}, model={}).",
        display_identifier(&account),
        endpoint.driver,
        model.as_deref().unwrap_or(&endpoint.model)
    );
    Ok(())
}

/// Credential presence label shared by `alan connection` and `alan account` views:
/// `configured`, `none` (no-auth endpoint), or `unset`.
pub(super) fn credential_state(profile: &ConnectionProfile) -> &'static str {
    credential_state_with_adc(
        profile,
        alan_auth::google::resolve_adc_credentials_path().is_some(),
    )
}

pub(super) fn credential_state_with_adc(
    profile: &ConnectionProfile,
    adc_present: bool,
) -> &'static str {
    if profile.credential_id.is_some() {
        "configured"
    } else if profile_allows_no_auth(profile.provider, &profile.settings) {
        "none"
    } else if adc_present
        && profile.provider == LlmProvider::GoogleGeminiGenerateContent
        && !profile.settings.contains_key("base_url")
    {
        "configured"
    } else {
        "unset"
    }
}

/// One `alan connection list` row. Endpoint-backed profiles expose `driver=` and the
/// credential-free `endpoint=`; no-auth profiles print `credential=none`.
pub(super) fn profile_list_line(
    profile_id: &str,
    profile: &ConnectionProfile,
    is_default: bool,
) -> String {
    let mut line = format!(
        "{} | provider={}",
        display_identifier(profile_id),
        profile.provider.as_str()
    );
    if let Some(driver) = profile.settings.get("driver").filter(|d| !d.is_empty()) {
        line.push_str(&format!(" | driver={driver}"));
    }
    if let Some(endpoint) = profile
        .settings
        .get("base_url")
        .and_then(|url| display_endpoint(url))
    {
        line.push_str(&format!(" | endpoint={endpoint}"));
    }
    line.push_str(&format!(" | credential={}", credential_state(profile)));
    if is_default {
        line.push_str(" | default");
    }
    line
}

/// Best-effort `/models` probe. Any failure yields an empty list.
pub(crate) async fn probe_models(endpoint: &CustomEndpoint, api_key: Option<&str>) -> Vec<String> {
    probe_models_inner(endpoint, api_key)
        .await
        .unwrap_or_default()
}

async fn probe_models_inner(
    endpoint: &CustomEndpoint,
    api_key: Option<&str>,
) -> Result<Vec<String>> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .build()?;
    let url = format!("{}/models", endpoint.base_url);
    let mut request = client.get(url);
    for (name, value) in &endpoint.headers {
        request = request.header(name, value);
    }
    if let Some(key) = api_key.filter(|key| !key.is_empty()) {
        request = match endpoint.provider {
            LlmProvider::AnthropicMessages => request
                .header("x-api-key", key)
                .header("anthropic-version", "2023-06-01"),
            LlmProvider::GoogleGeminiGenerateContent => request.header("x-goog-api-key", key),
            _ => request.bearer_auth(key),
        };
    }
    let body: serde_json::Value = request.send().await?.error_for_status()?.json().await?;
    let mut models: Vec<String> = body
        .get("data")
        .or_else(|| body.get("models"))
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let id = entry.get("id").or_else(|| entry.get("name"))?.as_str()?;
            Some(id.strip_prefix("models/").unwrap_or(id).to_string())
        })
        .collect();
    models.sort();
    models.dedup();
    Ok(models)
}

fn prompt_nonempty(prompt: &str) -> Result<String> {
    loop {
        let answer = prompt_line(prompt)?.context("input closed before login completed")?;
        if !answer.is_empty() {
            return Ok(answer);
        }
    }
}

/// Execute interactive `alan login custom`.
pub(crate) async fn run_login_custom(profile_override: Option<&str>) -> Result<()> {
    anyhow::ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "`alan login custom` is interactive; use `alan account add custom --protocol ... --base-url ... --model ...` in scripts"
    );
    println!("Select the endpoint's wire protocol:");
    for (index, (id, label)) in PROTOCOLS.iter().enumerate() {
        println!("  {}) {id} - {label}", index + 1);
    }
    let choice = prompt_line("Protocol [1]: ")?.unwrap_or_default();
    let protocol = match choice.as_str() {
        "" => PROTOCOLS[0].0.to_string(),
        other => match other
            .parse::<usize>()
            .ok()
            .and_then(|n| PROTOCOLS.get(n.checked_sub(1)?))
        {
            Some((id, _)) => (*id).to_string(),
            None => parse_protocol(other)?.1.to_string(),
        },
    };

    let base_url = loop {
        let raw = prompt_nonempty("Base URL (e.g. https://api.example.com/v1): ")?;
        match normalize_base_url(&raw) {
            Ok(url) => break url,
            Err(error) => eprintln!("{error:#}"),
        }
    };
    if let Some(warning) = insecure_http_warning(&base_url) {
        eprintln!("{warning}");
    }

    let probe = CustomEndpoint::new(&protocol, &base_url, "probe", BTreeMap::new(), false)?;
    let key_prompt = if probe.may_omit_key() && is_loopback_base_url(&base_url) {
        "API key (leave empty for none): "
    } else {
        "API key: "
    };
    let key = loop {
        let key = prompt_secret_input(key_prompt)?;
        if !key.is_empty() || probe.may_omit_key() {
            break key;
        }
    };
    let headers = loop {
        let line = prompt_line("Extra headers (Key:Value, comma separated; empty to skip): ")?
            .unwrap_or_default();
        match parse_header_list(&line) {
            Ok(headers) => break headers,
            Err(error) => eprintln!("{error:#}"),
        }
    };

    let mut endpoint = CustomEndpoint::new(&protocol, &base_url, "probe", headers, false)?;
    println!("Fetching models...");
    let models = probe_models(&endpoint, Some(&key)).await;
    endpoint.model = if models.is_empty() {
        println!("Could not list models; enter a model ID manually.");
        prompt_nonempty("Model ID: ")?
    } else {
        println!("Available models:");
        for (index, model) in models.iter().enumerate() {
            println!("  {}) {model}", index + 1);
        }
        let answer = prompt_line("Model number or ID [1]: ")?.unwrap_or_default();
        match answer.as_str() {
            "" => models[0].clone(),
            other => other
                .parse::<usize>()
                .ok()
                .and_then(|n| models.get(n.checked_sub(1)?))
                .cloned()
                .unwrap_or_else(|| other.to_string()),
        }
    };

    let suggested = match profile_override {
        Some(id) => validated_profile_id(id)?,
        None => {
            let system = alan_os_host::SystemStorePaths::detect()?;
            let metadata = connection_metadata_at(&system.connection_bindings()?).await?;
            available_profile_id(&metadata.1, &base_url)
        }
    };
    let account = if profile_override.is_some() {
        suggested
    } else {
        let answer = prompt_line(&format!("Profile ID [{suggested}]: "))?.unwrap_or_default();
        if answer.is_empty() { suggested } else { answer }
    };
    let (account, model) =
        save_custom_endpoint(&endpoint, Some(&account), None, Some(&key), true).await?;
    super::login_providers::reload_selected_instance().await?;
    if !key.trim().is_empty() {
        super::account::billing::best_effort_post_login_quota_probe(&account).await;
    }
    println!(
        "Connected {} (provider={}, model={}) and set as default profile.",
        display_identifier(&account),
        endpoint.driver,
        model.as_deref().unwrap_or(&endpoint.model)
    );
    Ok(())
}

pub(crate) fn print_connection_list_json(
    connections: &alan_service_manager::ConnectionsFile,
) -> Result<()> {
    let profiles: Vec<serde_json::Value> = connections
        .profiles
        .iter()
        .map(|(id, p)| {
            serde_json::json!({
                "id": id,
                "provider": p.provider.as_str(),
                "label": p.label,
                "model": p.settings.get("model"),
                "credential": credential_state(p),
                "is_default": connections.default_profile.as_deref() == Some(id),
            })
        })
        .collect();
    let builtins: Vec<&str> = alan_service_manager::first_party_provider_catalog()
        .iter()
        .map(|d| d.provider_id.as_str())
        .collect();
    println!(
        "{}",
        super::encode_cli_json(&serde_json::json!({
            "default_profile": connections.default_profile,
            "profiles": profiles,
            "first_party_providers": builtins,
        }))?
    );
    Ok(())
}

pub(crate) fn print_connection_show_json(
    profile_id: &str,
    profile: &alan_service_manager::ConnectionProfile,
    is_default: bool,
) -> Result<()> {
    let mut keys: Vec<&String> = profile.settings.keys().collect();
    keys.sort();
    println!(
        "{}",
        super::encode_cli_json(&serde_json::json!({
            "id": profile_id,
            "provider": profile.provider.as_str(),
            "label": profile.label,
            "credential": credential_state(profile),
            "is_default": is_default,
            "settings_keys": keys,
        }))?
    );
    Ok(())
}

pub(crate) fn print_connection_current_json(
    connections: &alan_service_manager::ConnectionsFile,
) -> Result<()> {
    println!(
        "{}",
        super::encode_cli_json(&serde_json::json!({
            "effective_profile": connections.default_profile,
            "source": "default_profile",
        }))?
    );
    Ok(())
}

#[cfg(test)]
#[path = "custom_endpoint_tests.rs"]
mod tests;

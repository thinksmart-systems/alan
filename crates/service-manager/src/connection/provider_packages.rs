//! Extension `provider` package resolution and availability gating for Connection Service.

use std::collections::BTreeMap;
use std::net::IpAddr;

use alan_agent_engine::LlmProvider;
use anyhow::{Context, Result, bail, ensure};
use reqwest::header::{HeaderName, HeaderValue};

/// Canonical `ConnectionProfile.settings` key for extra custom HTTP headers (JSON object).
pub const CUSTOM_HEADERS_SETTING_KEY: &str = "custom_headers";

/// Canonical `ConnectionProfile.settings` key for explicit authentication mode (`"none"` or `"api_key"`).
pub const AUTH_MODE_SETTING_KEY: &str = "auth_mode";

/// Explicit no-auth mode value for local/unauthenticated OpenAI-compatible endpoints.
pub const AUTH_MODE_NONE: &str = "none";

/// Explicit API-key auth mode value.
pub const AUTH_MODE_API_KEY: &str = "api_key";

/// HTTP header names forbidden in `custom_headers` so credentials always stay in Host `SecretStore`.
pub const FORBIDDEN_CUSTOM_HEADER_NAMES: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "x-api-key",
    "x-goog-api-key",
    "cookie",
];

/// Returns `true` when `name` is an authentication/credential header forbidden in `custom_headers`.
pub fn is_forbidden_custom_header(name: &str) -> bool {
    let trimmed = name.trim();
    FORBIDDEN_CUSTOM_HEADER_NAMES
        .iter()
        .any(|forbidden| trimmed.eq_ignore_ascii_case(forbidden))
}

/// Validates a map of extra HTTP headers for custom endpoints.
///
/// Rejects invalid HTTP header names/values and forbids credential-bearing headers
/// (`authorization`, `proxy-authorization`, `x-api-key`, `x-goog-api-key`, `cookie`).
pub fn validate_custom_headers(headers: &BTreeMap<String, String>) -> Result<()> {
    for (name, value) in headers {
        ensure!(
            !name.is_empty() && name == name.trim(),
            "invalid custom HTTP header name `{name}`"
        );
        HeaderName::from_bytes(name.as_bytes())
            .with_context(|| format!("invalid custom HTTP header name `{name}`"))?;
        if is_forbidden_custom_header(name) {
            bail!(
                "custom header `{name}` is forbidden; store credentials in Host SecretStore instead"
            );
        }
        HeaderValue::from_str(value)
            .with_context(|| format!("invalid HTTP header value for `{name}`"))?;
    }
    Ok(())
}

/// Parses and validates the JSON object stored under `ConnectionProfile.settings["custom_headers"]`.
pub fn parse_custom_headers(raw: &str) -> Result<BTreeMap<String, String>> {
    if raw.trim().is_empty() {
        return Ok(BTreeMap::new());
    }
    let headers: BTreeMap<String, String> = serde_json::from_str(raw)
        .context("`custom_headers` must be a JSON object mapping header names to string values")?;
    validate_custom_headers(&headers)?;
    Ok(headers)
}

/// Validates and serializes extra HTTP headers into canonical JSON for `ConnectionProfile.settings`.
pub fn format_custom_headers(headers: &BTreeMap<String, String>) -> Result<String> {
    validate_custom_headers(headers)?;
    serde_json::to_string(headers).context("encode `custom_headers` JSON")
}

/// Returns `true` when `url` is an HTTP(S) URL targeting a loopback host (`localhost`, `127.0.0.1`, `::1`).
pub fn is_loopback_base_url(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url.trim()) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    host.eq_ignore_ascii_case("localhost")
        || host
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Returns `true` when `provider` with `settings` is allowed to omit a Host credential.
pub fn profile_allows_no_auth(provider: LlmProvider, settings: &BTreeMap<String, String>) -> bool {
    if !matches!(
        provider,
        LlmProvider::OpenAiChatCompletionsCompatible | LlmProvider::OpenAiResponses
    ) {
        return false;
    }
    let explicit_none = settings
        .get(AUTH_MODE_SETTING_KEY)
        .is_some_and(|mode| mode.trim().eq_ignore_ascii_case(AUTH_MODE_NONE));
    let loopback = settings
        .get("base_url")
        .is_some_and(|url| is_loopback_base_url(url));
    explicit_none || loopback
}

use crate::connection_profile::{
    ConnectionProfile, ConnectionsFile, first_party_provider_catalog, normalize_profile_settings,
    validate_profile_settings,
};
use crate::{PackageService, PackageState, ProviderPackageExport};

/// Prefix stored in [`ConnectionProfile::source`] for package-backed provider connections.
pub const PROVIDER_PACKAGE_SOURCE_PREFIX: &str = "pkg:";

/// Returns the durable `ConnectionProfile.source` marker binding a profile to `package_id`.
pub fn provider_package_source(package_id: &str) -> String {
    format!("{PROVIDER_PACKAGE_SOURCE_PREFIX}{package_id}")
}

/// Returns the durable `ConnectionProfile.source` marker binding a profile to one exact
/// `llm_drivers` export (`pkg:<package-id>/<provider-id>`) inside a composable package.
pub fn provider_package_driver_source(package_id: &str, provider_id: &str) -> String {
    format!("{PROVIDER_PACKAGE_SOURCE_PREFIX}{package_id}/{provider_id}")
}

/// Parses `pkg:<package-id>` or `pkg:<package-id>/<provider-id>` into the package ID and the
/// optionally selected `llm_drivers` provider ID.
pub fn parse_provider_package_source(source: &str) -> Option<(&str, Option<&str>)> {
    let rest = source.strip_prefix(PROVIDER_PACKAGE_SOURCE_PREFIX)?;
    match rest.split_once('/') {
        Some((package_id, provider_id)) => {
            (!package_id.is_empty() && !provider_id.is_empty() && !provider_id.contains('/'))
                .then_some((package_id, Some(provider_id)))
        }
        None => (!rest.is_empty()).then_some((rest, None)),
    }
}

/// Extracts the Quartermaster package ID when `source` references a provider package
/// (`pkg:<id>` or `pkg:<id>/<provider-id>`).
pub fn package_id_from_profile_source(source: &str) -> Option<&str> {
    parse_provider_package_source(source).map(|(package_id, _)| package_id)
}

/// Maps an extension package protocol name onto Alan's built-in `crates/llm` protocol adapter.
pub fn protocol_to_llm_provider(protocol: &str) -> Result<LlmProvider> {
    match protocol.trim().to_ascii_lowercase().as_str() {
        "anthropic_messages" | "anthropic" => Ok(LlmProvider::AnthropicMessages),
        "openai_chat_completions" => Ok(LlmProvider::OpenAiChatCompletions),
        "openai_chat" | "openai_chat_completions_compatible" | "openai-compatible" => {
            Ok(LlmProvider::OpenAiChatCompletionsCompatible)
        }
        "openai_responses" => Ok(LlmProvider::OpenAiResponses),
        "gemini_generate_content" | "google_gemini_generate_content" | "gemini" => {
            Ok(LlmProvider::GoogleGeminiGenerateContent)
        }
        "decisions_native" | "decisions-native" | "typesafe_evaluation" | "typesafe" => {
            Ok(LlmProvider::TypesafeEvaluation)
        }
        other => bail!("unsupported extension provider protocol `{other}`"),
    }
}

/// Verifies whether `profile`'s backing provider package (if package-bound) is currently installed.
pub fn validate_provider_package_for_profile(
    packages: Option<&PackageService>,
    profile: &ConnectionProfile,
) -> Result<Option<ProviderPackageExport>> {
    let Some((package_id, selected_driver)) = parse_provider_package_source(&profile.source) else {
        return Ok(None);
    };
    let packages = packages.with_context(|| {
        format!("provider package `{package_id}` requires an active Package Service")
    })?;
    let record = packages.resolve(package_id).with_context(|| {
        format!("provider package `{package_id}` is not installed or is retiring")
    })?;
    ensure!(
        record.state == PackageState::Installed && !record.facets.llm_drivers.is_empty(),
        "package `{package_id}` is not an active llm_drivers package"
    );
    let export = match selected_driver {
        // Exact selection: never fall back to another driver sharing the same protocol.
        Some(provider_id) => record
            .facets
            .llm_drivers
            .iter()
            .find(|driver| driver.provider_id == provider_id)
            .cloned()
            .with_context(|| {
                format!("package `{package_id}` does not export llm_driver `{provider_id}`")
            })?,
        // Legacy `pkg:<id>` sources keep their original protocol-matching resolution.
        None => record
            .facets
            .llm_drivers
            .iter()
            .find(|driver| {
                protocol_to_llm_provider(&driver.protocol).ok() == Some(profile.provider)
            })
            .or_else(|| record.facets.llm_drivers.first())
            .cloned()
            .with_context(|| {
                format!("package `{package_id}` lacks an llm_driver adapter export")
            })?,
    };
    alan_llmfs::validate_base_url(&export.default_base_url)?;
    let expected_provider = protocol_to_llm_provider(&export.protocol)?;
    ensure!(
        expected_provider == profile.provider,
        "provider package `{package_id}` protocol `{}` does not match profile provider `{}`",
        export.protocol,
        profile.provider.as_str()
    );
    Ok(Some(export))
}

/// Returns a copy of `connections` with omitted settings on `profile_id` filled from its installed
/// provider package descriptor (such as `default_base_url` and `default_model`).
pub(crate) fn hydrate_connections_with_package_defaults(
    packages: Option<&PackageService>,
    connections: &ConnectionsFile,
    profile_id: &str,
) -> ConnectionsFile {
    let mut hydrated = connections.clone();
    let Some(profile) = hydrated.profiles.get_mut(profile_id) else {
        return hydrated;
    };
    let Ok(Some(export)) = validate_provider_package_for_profile(packages, profile) else {
        return hydrated;
    };
    if profile
        .settings
        .get("base_url")
        .map(String::as_str)
        .map(str::trim)
        .is_none_or(str::is_empty)
    {
        profile
            .settings
            .insert("base_url".to_string(), export.default_base_url);
    }
    if profile
        .settings
        .get("model")
        .map(String::as_str)
        .map(str::trim)
        .is_none_or(str::is_empty)
        && let Some(default_model) = export.default_model
    {
        profile.settings.insert("model".to_string(), default_model);
    }
    hydrated
}

/// Resolves a CLI/API provider selector (`<first-party>`, `pkg:<package-id>`, or installed extension
/// protocol/id) without keeping non-first-party adapters in the built-in first-party wizard catalog.
pub fn resolve_provider_selection(
    raw: &str,
    packages: Option<&PackageService>,
) -> Result<(LlmProvider, Option<(String, ProviderPackageExport)>)> {
    let trimmed = raw.trim();
    ensure!(!trimmed.is_empty(), "provider must not be blank");

    if trimmed.starts_with(PROVIDER_PACKAGE_SOURCE_PREFIX) {
        let packages =
            packages.context("Package Service is unavailable to resolve `pkg:` provider")?;
        let (record, export) = packages.resolve_provider_package(trimmed)?;
        let llm_provider = protocol_to_llm_provider(&export.protocol)?;
        return Ok((llm_provider, Some((record.id, export))));
    }

    if let Some(builtin) = parse_builtin_provider_name(trimmed) {
        let descriptor = ConnectionsFile::profile_descriptor(builtin);
        if descriptor.first_party || is_builtin_protocol_driver(builtin) {
            return Ok((builtin, None));
        }
        if let Some(packages) = packages
            && let Ok((record, export)) = packages.resolve_provider_package(builtin.as_str())
        {
            let llm_provider = protocol_to_llm_provider(&export.protocol)?;
            return Ok((llm_provider, Some((record.id, export))));
        }
        let first_party = first_party_provider_catalog()
            .iter()
            .map(|d| d.provider_id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        bail!(
            "Provider `{}` is not a built-in first-party provider (offered choices: {}; install a Quartermaster `provider` package first via `alan q install <path>`)",
            builtin.as_str(),
            first_party
        );
    }

    if let Some(packages) = packages
        && let Ok((record, export)) = packages.resolve_provider_package(trimmed)
    {
        let llm_provider = protocol_to_llm_provider(&export.protocol)?;
        return Ok((llm_provider, Some((record.id, export))));
    }

    let first_party = first_party_provider_catalog()
        .iter()
        .map(|d| d.provider_id.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    bail!(
        "Unsupported provider `{trimmed}` (first-party built-ins: {first_party}; or install a Quartermaster `provider` package)"
    )
}

/// Applies installed `provider` package default settings before normalizing/validating profile settings.
pub fn normalize_settings_with_provider_package(
    provider: LlmProvider,
    export: Option<&ProviderPackageExport>,
    overrides: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>> {
    let mut merged = BTreeMap::new();
    if let Some(export) = export {
        merged.insert("base_url".to_string(), export.default_base_url.clone());
        if let Some(model) = export.default_model.as_deref() {
            merged.insert("model".to_string(), model.to_string());
        }
    }
    for (key, value) in overrides {
        merged.insert(key.clone(), value.clone());
    }
    let normalized = normalize_profile_settings(provider, &merged);
    validate_profile_settings(provider, &normalized)?;
    Ok(normalized)
}

fn is_builtin_protocol_driver(provider: LlmProvider) -> bool {
    matches!(
        provider,
        LlmProvider::OpenAiChatCompletionsCompatible
            | LlmProvider::OpenAiResponses
            | LlmProvider::AnthropicMessages
            | LlmProvider::GoogleGeminiGenerateContent
            | LlmProvider::TypesafeEvaluation
    )
}

fn parse_builtin_provider_name(raw: &str) -> Option<LlmProvider> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "openai_responses" | "openai-responses" | "openai" => Some(LlmProvider::OpenAiResponses),
        "chatgpt" | "chatgpt_responses" | "codex" => Some(LlmProvider::Chatgpt),
        "google_gemini_generate_content"
        | "gemini_generate_content"
        | "gemini-generate-content"
        | "vertex"
        | "gemini" => Some(LlmProvider::GoogleGeminiGenerateContent),
        "openrouter" => Some(LlmProvider::OpenRouter),
        "openai_chat_completions" => Some(LlmProvider::OpenAiChatCompletions),
        "openai_chat"
        | "openai-chat"
        | "openai_chat_completions_compatible"
        | "openai_compatible"
        | "openai-compatible"
        | "compatible" => Some(LlmProvider::OpenAiChatCompletionsCompatible),
        "anthropic_messages" | "anthropic-messages" | "anthropic" => {
            Some(LlmProvider::AnthropicMessages)
        }
        "decisions_native" | "decisions-native" | "typesafe_evaluation" | "typesafe" => {
            Some(LlmProvider::TypesafeEvaluation)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PackageCommand, PackageSnapshot, PackageSnapshotEntry};

    #[test]
    fn hydrates_omitted_base_url_and_model_from_installed_provider_package() {
        let packages = PackageService::ephemeral().unwrap();
        let manifest = std::fs::read(
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("packages/anthropic-provider/alan-package.toml"),
        )
        .unwrap();
        let adapter = std::fs::read(
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("packages/anthropic-provider/adapter.toml"),
        )
        .unwrap();
        let install = packages
            .execute(PackageCommand::Install {
                request_id: "install-anth".to_string(),
                package_id: "anthropic-provider".to_string(),
                snapshot: PackageSnapshot {
                    source_name: "anthropic-provider".to_string(),
                    entries: vec![
                        PackageSnapshotEntry {
                            path: "alan-package.toml".to_string(),
                            bytes: manifest,
                            executable: false,
                        },
                        PackageSnapshotEntry {
                            path: "adapter.toml".to_string(),
                            bytes: adapter,
                            executable: false,
                        },
                    ],
                },
            })
            .unwrap();
        assert!(install.success, "{}", install.message);

        let mut connections = ConnectionsFile::default();
        connections.profiles.insert(
            "claude".to_string(),
            ConnectionProfile {
                provider: LlmProvider::AnthropicMessages,
                label: None,
                credential_id: Some("claude-cred".to_string()),
                created_at: chrono::Utc::now(),
                updated_at: chrono::Utc::now(),
                source: provider_package_source("anthropic-provider"),
                settings: BTreeMap::new(),
            },
        );
        let hydrated =
            hydrate_connections_with_package_defaults(Some(&packages), &connections, "claude");
        let hydrated_settings = &hydrated.profiles["claude"].settings;
        assert_eq!(
            hydrated_settings.get("base_url").map(String::as_str),
            Some("https://api.anthropic.com/v1")
        );
        assert_eq!(
            hydrated_settings.get("model").map(String::as_str),
            Some("claude-sonnet-4-6")
        );
    }

    fn composable_two_driver_snapshot() -> PackageSnapshot {
        PackageSnapshot {
            source_name: "acme-llm".to_string(),
            entries: vec![PackageSnapshotEntry {
                path: "alan-package.toml".to_string(),
                bytes: br#"
schema_version = 2
version = "1.0.0"
description = "Two same-protocol llm_drivers presets"

[[llm_drivers]]
provider_id = "acme_fast"
protocol = "anthropic_messages"
display_name = "Acme Fast"
default_base_url = "https://fast.acme.example/v1"
default_model = "acme-fast-1"
models = ["acme-fast-1", "acme-fast-mini"]
auth_mode = "header_api_key"
api_key_header = "x-api-key"

[[llm_drivers]]
provider_id = "acme_smart"
protocol = "anthropic_messages"
display_name = "Acme Smart"
default_base_url = "https://smart.acme.example/v1"
default_model = "acme-smart-1"
models = ["acme-smart-1", "acme-smart-max"]
auth_mode = "header_api_key"
api_key_header = "x-api-key"
"#
                .to_vec(),
                executable: false,
            }],
        }
    }

    fn profile_with_source(source: String) -> ConnectionProfile {
        ConnectionProfile {
            provider: LlmProvider::AnthropicMessages,
            label: None,
            credential_id: Some("acme-cred".to_string()),
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            source,
            settings: BTreeMap::new(),
        }
    }

    #[test]
    fn selected_same_protocol_llm_driver_keeps_its_own_models_and_defaults() {
        let packages = PackageService::ephemeral().unwrap();
        let install = packages
            .execute(PackageCommand::Install {
                request_id: "install-acme".to_string(),
                package_id: "acme-llm".to_string(),
                snapshot: composable_two_driver_snapshot(),
            })
            .unwrap();
        assert!(install.success, "{}", install.message);

        // Source markers round-trip both legacy and exact-driver forms.
        let smart_source = provider_package_driver_source("acme-llm", "acme_smart");
        assert_eq!(smart_source, "pkg:acme-llm/acme_smart");
        assert_eq!(
            parse_provider_package_source(&smart_source),
            Some(("acme-llm", Some("acme_smart")))
        );
        assert_eq!(
            parse_provider_package_source("pkg:acme-llm"),
            Some(("acme-llm", None))
        );
        assert_eq!(
            package_id_from_profile_source(&smart_source),
            Some("acme-llm")
        );
        assert_eq!(parse_provider_package_source("pkg:acme-llm/"), None);

        // Selecting the second preset (by exact source or bare provider id) resolves exactly it.
        for selector in ["pkg:acme-llm/acme_smart", "acme_smart"] {
            let (provider, selected) =
                resolve_provider_selection(selector, Some(&packages)).unwrap();
            assert_eq!(provider, LlmProvider::AnthropicMessages);
            let (pkg_id, export) = selected.unwrap();
            assert_eq!(pkg_id, "acme-llm");
            assert_eq!(export.provider_id, "acme_smart", "selector `{selector}`");
        }
        // A bare multi-driver package reference is ambiguous and fails closed.
        assert!(resolve_provider_selection("pkg:acme-llm", Some(&packages)).is_err());

        // A profile bound to the second preset publishes ITS models, not the first preset's.
        let smart_profile = profile_with_source(smart_source);
        let export = validate_provider_package_for_profile(Some(&packages), &smart_profile)
            .unwrap()
            .unwrap();
        assert_eq!(export.provider_id, "acme_smart");
        assert_eq!(export.models, vec!["acme-smart-1", "acme-smart-max"]);

        // Omitted settings hydrate from the selected preset.
        let mut connections = ConnectionsFile::default();
        connections
            .profiles
            .insert("acme".to_string(), smart_profile);
        let hydrated =
            hydrate_connections_with_package_defaults(Some(&packages), &connections, "acme");
        let settings = &hydrated.profiles["acme"].settings;
        assert_eq!(
            settings.get("base_url").map(String::as_str),
            Some("https://smart.acme.example/v1")
        );
        assert_eq!(
            settings.get("model").map(String::as_str),
            Some("acme-smart-1")
        );

        // A removed/unknown selected driver fails closed instead of falling back.
        let ghost = profile_with_source(provider_package_driver_source("acme-llm", "ghost"));
        assert!(validate_provider_package_for_profile(Some(&packages), &ghost).is_err());
    }
}

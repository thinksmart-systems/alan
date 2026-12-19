use super::{ProviderConfig, ProviderType, create_provider};
use crate::CalibrationKind;
use crate::routing::{ProtocolDriver, ProviderPreset};

#[test]
fn provider_type_native_decision_metadata_matches_created_providers() {
    assert!(ProviderType::GoogleGeminiGenerateContent.supports_native_decisions());
    assert!(ProviderType::OpenAiResponses.supports_native_decisions());
    assert!(ProviderType::OpenRouter.supports_native_decisions());
    assert!(ProviderType::TypesafeEvaluation.supports_native_decisions());

    assert!(!ProviderType::ChatgptResponses.supports_native_decisions());
    assert!(!ProviderType::OpenAiChatCompletions.supports_native_decisions());
    assert!(!ProviderType::OpenAiChatCompletionsCompatible.supports_native_decisions());
    assert!(!ProviderType::AnthropicMessages.supports_native_decisions());

    for provider_type in [
        ProviderType::GoogleGeminiGenerateContent,
        ProviderType::OpenAiResponses,
        ProviderType::OpenRouter,
        ProviderType::TypesafeEvaluation,
    ] {
        assert_eq!(
            provider_type.default_decision_calibration(),
            Some(CalibrationKind::Calibrated)
        );
    }

    for provider_type in [
        ProviderType::ChatgptResponses,
        ProviderType::OpenAiChatCompletions,
        ProviderType::OpenAiChatCompletionsCompatible,
        ProviderType::AnthropicMessages,
    ] {
        assert_eq!(provider_type.default_decision_calibration(), None);
    }
}

#[test]
fn factory_decision_capabilities_and_fallback_wiring_stay_consistent() {
    let dir = tempfile::TempDir::new().unwrap();
    let chatgpt_auth_path = dir.path().join("auth.json");

    let cases: Vec<(&str, ProviderConfig)> = vec![
        (
            "gemini_adc",
            ProviderConfig::google_gemini_generate_content("my-proj", "gemini-decision-1"),
        ),
        (
            "gemini_express",
            ProviderConfig::google_gemini_express("express-key", "gemini-decision-1"),
        ),
        (
            "openai_responses",
            ProviderConfig::openai_responses("sk-test", "gpt-5.4"),
        ),
        (
            "openrouter",
            ProviderConfig::openrouter("or-test", "openai/gpt-5"),
        ),
        (
            "typesafe",
            ProviderConfig::typesafe_evaluation("ts-test", "jev-1.13.0"),
        ),
        (
            "openai_chat_default",
            ProviderConfig::openai_chat_completions("sk-test", "gpt-5"),
        ),
        (
            "openai_chat_fallback",
            ProviderConfig::openai_chat_completions("sk-test", "gpt-5")
                .with_decision_fallback(true),
        ),
        (
            "openai_compat_default",
            ProviderConfig::openai_chat_completions_compatible("sk-test", "local-model"),
        ),
        (
            "openai_compat_fallback",
            ProviderConfig::openai_chat_completions_compatible("sk-test", "local-model")
                .with_decision_fallback(true),
        ),
        (
            "anthropic_default",
            ProviderConfig::anthropic_messages("sk-ant", "claude-sonnet-4-5"),
        ),
        (
            "anthropic_fallback",
            ProviderConfig::anthropic_messages("sk-ant", "claude-sonnet-4-5")
                .with_decision_fallback(true),
        ),
        (
            "chatgpt_default",
            ProviderConfig::chatgpt("gpt-5.4").with_chatgpt_auth_storage_path(&chatgpt_auth_path),
        ),
        (
            "chatgpt_fallback",
            ProviderConfig::chatgpt("gpt-5.4")
                .with_chatgpt_auth_storage_path(&chatgpt_auth_path)
                .with_decision_fallback(true),
        ),
    ];

    for (label, config) in cases {
        let expected_supports = config.supports_decisions();
        let expected_calibration = config.decision_calibration();
        let provider = create_provider(config).expect(label);
        assert_eq!(
            provider.supports_decisions(),
            expected_supports,
            "supports_decisions mismatch for {label}"
        );
        assert_eq!(
            provider.decision_calibration(),
            expected_calibration,
            "decision_calibration mismatch for {label}"
        );
        assert_eq!(
            provider.supports_choice_evaluation(),
            expected_supports,
            "supports_choice_evaluation mismatch for {label}"
        );
    }
}

#[test]
fn preset_configs_route_to_expected_provider_types_and_drivers() {
    let cases = [
        (
            ProviderPreset::OpenAi,
            ProviderType::OpenAiResponses,
            ProtocolDriver::OpenAiResponses,
            Some("https://api.openai.com/v1"),
        ),
        (
            ProviderPreset::Chatgpt,
            ProviderType::ChatgptResponses,
            ProtocolDriver::OpenAiResponses,
            Some("https://api.openai.com/v1"),
        ),
        (
            ProviderPreset::VertexGemini,
            ProviderType::GoogleGeminiGenerateContent,
            ProtocolDriver::GeminiGenerateContent,
            None,
        ),
        (
            ProviderPreset::OpenRouter,
            ProviderType::OpenRouter,
            ProtocolDriver::OpenAiChat,
            Some("https://openrouter.ai/api/v1"),
        ),
        (
            ProviderPreset::Typesafe,
            ProviderType::TypesafeEvaluation,
            ProtocolDriver::DecisionsNative,
            None,
        ),
        (
            ProviderPreset::CommandCode,
            ProviderType::OpenAiChatCompletionsCompatible,
            ProtocolDriver::OpenAiChat,
            Some("https://api.commandcode.ai/provider/v1"),
        ),
        (
            ProviderPreset::OpenCodeGo,
            ProviderType::OpenAiChatCompletionsCompatible,
            ProtocolDriver::OpenAiChat,
            Some("https://opencode.ai/zen/go/v1"),
        ),
        (
            ProviderPreset::OpenCodeZen,
            ProviderType::OpenAiChatCompletionsCompatible,
            ProtocolDriver::OpenAiChat,
            Some("https://opencode.ai/zen/v1"),
        ),
        (
            ProviderPreset::DeepSeek,
            ProviderType::OpenAiChatCompletionsCompatible,
            ProtocolDriver::OpenAiChat,
            Some("https://api.deepseek.com/v1"),
        ),
    ];

    for (preset, provider_type, driver, base_url) in cases {
        let config =
            ProviderConfig::for_preset(preset, None, Some("key".to_string()), "model").unwrap();
        assert_eq!(config.provider_type, provider_type, "{preset}");
        assert_eq!(config.protocol_driver(), driver, "{preset}");
        assert_eq!(config.base_url.as_deref(), base_url, "{preset}");
        assert_eq!(config.model, "model");
    }
}

#[test]
fn gemini_custom_base_url_with_api_key_routes_to_compatible_client() {
    let mut headers = std::collections::HashMap::new();
    headers.insert("X-Org-Id".to_string(), "acme".to_string());
    let config = ProviderConfig::google_gemini_express("gk-custom", "gemini-2.5-pro")
        .with_base_url("https://proxy.example.com/v1beta")
        .with_headers(headers);
    let provider = create_provider(config).expect("gemini compatible client");
    assert!(provider.supports_generation());
    assert!(!provider.supports_decisions());
}

#[test]
fn loopback_and_explicit_no_auth_openai_providers_build_without_api_key() {
    let mut compat_local = ProviderConfig::openai_chat_completions_compatible("", "llama3.2")
        .with_base_url("http://127.0.0.1:11434/v1");
    compat_local.api_key = None;
    assert!(create_provider(compat_local).is_ok());

    let mut responses_local =
        ProviderConfig::openai_responses("", "llama3.2").with_base_url("http://localhost:8000/v1");
    responses_local.api_key = None;
    assert!(create_provider(responses_local).is_ok());

    let mut compat_explicit = ProviderConfig::openai_chat_completions_compatible("", "vllm-model")
        .with_base_url("http://10.0.0.2:8000/v1")
        .with_no_auth(true);
    compat_explicit.api_key = None;
    assert!(create_provider(compat_explicit).is_ok());

    // Remote without allow_no_auth still fails without an API key.
    let mut remote = ProviderConfig::openai_chat_completions_compatible("", "model")
        .with_base_url("https://api.example.com/v1");
    remote.api_key = None;
    assert!(create_provider(remote).is_err());
}

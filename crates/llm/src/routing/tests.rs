use super::{PresetQuotaStrategy, ProtocolDriver, ProviderPreset};
use crate::factory::ProviderType;

#[test]
fn every_preset_resolves_its_preferred_driver_endpoint() {
    for preset in ProviderPreset::ALL {
        let driver = preset.preferred_driver();
        assert!(
            preset.supports_driver(driver),
            "{preset} must support its preferred driver {driver}"
        );
        assert!(
            preset
                .base_url(driver)
                .is_some_and(|url| url.starts_with("https://")),
            "{preset} exposes an https base URL for {driver}"
        );
        assert!(
            preset
                .url_path(driver)
                .is_some_and(|path| path.starts_with('/')),
            "{preset} exposes an absolute path for {driver}"
        );
    }
}

#[test]
fn presets_route_onto_the_expected_pure_drivers() {
    assert_eq!(
        ProviderPreset::OpenAi.preferred_driver(),
        ProtocolDriver::OpenAiResponses
    );
    assert_eq!(
        ProviderPreset::Chatgpt.preferred_driver(),
        ProtocolDriver::OpenAiResponses
    );
    assert_eq!(
        ProviderPreset::VertexGemini.preferred_driver(),
        ProtocolDriver::GeminiGenerateContent
    );
    assert_eq!(
        ProviderPreset::OpenRouter.preferred_driver(),
        ProtocolDriver::OpenAiChat
    );
    assert_eq!(
        ProviderPreset::Typesafe.preferred_driver(),
        ProtocolDriver::DecisionsNative
    );
    for preset in [
        ProviderPreset::CommandCode,
        ProviderPreset::OpenCodeGo,
        ProviderPreset::OpenCodeZen,
        ProviderPreset::DeepSeek,
    ] {
        assert_eq!(preset.preferred_driver(), ProtocolDriver::OpenAiChat);
        assert!(preset.supports_driver(ProtocolDriver::OpenAiChat));
    }
}

#[test]
fn subscription_presets_expose_their_documented_endpoints() {
    assert_eq!(
        ProviderPreset::OpenCodeGo.base_url(ProtocolDriver::OpenAiChat),
        Some("https://opencode.ai/zen/go/v1")
    );
    assert_eq!(
        ProviderPreset::OpenCodeGo.base_url(ProtocolDriver::AnthropicMessages),
        Some("https://opencode.ai/zen/go")
    );
    assert_eq!(
        ProviderPreset::OpenCodeGo.base_url(ProtocolDriver::GeminiGenerateContent),
        Some("https://opencode.ai/inference/go/v1")
    );

    assert_eq!(
        ProviderPreset::OpenCodeZen.base_url(ProtocolDriver::OpenAiChat),
        Some("https://opencode.ai/zen/v1")
    );
    assert_eq!(
        ProviderPreset::OpenCodeZen.base_url(ProtocolDriver::AnthropicMessages),
        Some("https://opencode.ai/zen")
    );
    assert!(ProviderPreset::OpenCodeZen.supports_native_decisions());

    assert_eq!(
        ProviderPreset::CommandCode.base_url(ProtocolDriver::OpenAiChat),
        Some("https://api.commandcode.ai/provider/v1")
    );
    assert_eq!(
        ProviderPreset::CommandCode.base_url(ProtocolDriver::AnthropicMessages),
        Some("https://api.commandcode.ai/provider")
    );

    assert_eq!(
        ProviderPreset::DeepSeek.base_url(ProtocolDriver::OpenAiChat),
        Some("https://api.deepseek.com/v1")
    );
}

#[test]
fn presets_do_not_cross_drivers_they_do_not_speak() {
    assert!(!ProviderPreset::DeepSeek.supports_driver(ProtocolDriver::AnthropicMessages));
    assert!(!ProviderPreset::Chatgpt.supports_driver(ProtocolDriver::OpenAiChat));
    assert!(!ProviderPreset::Typesafe.supports_driver(ProtocolDriver::OpenAiChat));
    assert_eq!(
        ProviderPreset::DeepSeek.base_url(ProtocolDriver::AnthropicMessages),
        None
    );
}

#[test]
fn native_decision_presets_match_driver_capabilities() {
    for preset in ProviderPreset::ALL {
        assert_eq!(
            preset.supports_native_decisions(),
            preset.supports_driver(ProtocolDriver::DecisionsNative),
            "{preset}"
        );
    }
    assert!(ProviderPreset::OpenAi.supports_native_decisions());
    assert!(ProviderPreset::VertexGemini.supports_native_decisions());
    assert!(ProviderPreset::OpenRouter.supports_native_decisions());
    assert!(ProviderPreset::Typesafe.supports_native_decisions());
    assert!(ProviderPreset::OpenCodeZen.supports_native_decisions());
    assert!(!ProviderPreset::Chatgpt.supports_native_decisions());
    assert!(!ProviderPreset::OpenCodeGo.supports_native_decisions());
}

#[test]
fn quota_strategies_match_the_preset_table() {
    assert_eq!(
        ProviderPreset::OpenCodeGo.quota_strategy(),
        PresetQuotaStrategy::Active {
            usage_url: "https://opencode.ai/zen/go/v1/usage"
        }
    );
    assert_eq!(
        ProviderPreset::OpenRouter.quota_strategy(),
        PresetQuotaStrategy::Active {
            usage_url: "https://openrouter.ai/api/v1/credits"
        }
    );
    assert_eq!(
        ProviderPreset::DeepSeek.quota_strategy(),
        PresetQuotaStrategy::Active {
            usage_url: "https://api.deepseek.com/user/balance"
        }
    );
    assert!(matches!(
        ProviderPreset::CommandCode.quota_strategy(),
        PresetQuotaStrategy::BestEffort { .. }
    ));
    assert_eq!(
        ProviderPreset::OpenCodeZen.quota_strategy(),
        PresetQuotaStrategy::BestEffort {
            usage_url: "https://opencode.ai/console/api/billing/status"
        }
    );
    for preset in [
        ProviderPreset::OpenAi,
        ProviderPreset::Chatgpt,
        ProviderPreset::VertexGemini,
        ProviderPreset::Typesafe,
    ] {
        assert_eq!(preset.quota_strategy(), PresetQuotaStrategy::Passive);
        assert!(!preset.quota_strategy().is_active());
    }
}

#[test]
fn every_preset_and_anthropic_expose_official_console_urls() {
    for preset in ProviderPreset::ALL {
        let url = preset.console_url().expect("console URL");
        assert!(
            url.starts_with("https://"),
            "{preset} console URL must use https: {url}"
        );
    }
    assert_eq!(
        super::anthropic_console_url(),
        "https://console.anthropic.com/settings/billing"
    );
    assert_eq!(
        super::console_url_for(None, ProtocolDriver::AnthropicMessages, None),
        Some("https://console.anthropic.com/settings/billing")
    );
    assert_eq!(
        super::console_url_for(
            None,
            ProtocolDriver::AnthropicMessages,
            Some("https://api.anthropic.com")
        ),
        Some("https://console.anthropic.com/settings/billing")
    );
    assert_eq!(
        super::console_url_for(
            None,
            ProtocolDriver::AnthropicMessages,
            Some("https://third-party.example.com/anthropic")
        ),
        None
    );
    assert_eq!(
        super::console_url_for(
            None,
            ProtocolDriver::OpenAiChat,
            Some("https://api.moonshot.cn/v1")
        ),
        Some("https://platform.moonshot.cn/console/account")
    );
    assert_eq!(
        super::console_url_for(
            None,
            ProtocolDriver::OpenAiChat,
            Some("https://api.siliconflow.com/v1")
        ),
        Some("https://cloud.siliconflow.com/expensebill")
    );
}

#[test]
fn unknown_preset_ids_are_rejected_without_a_compatibility_alias() {
    assert_eq!(ProviderPreset::from_name("unknown_provider"), None);
    assert_eq!(ProviderPreset::from_name("unknown-provider"), None);
    assert!("unknown_provider".parse::<ProviderPreset>().is_err());
    assert_eq!(
        ProviderPreset::from_legacy_provider_type(ProviderType::OpenAiChatCompletions),
        None
    );
}

#[test]
fn preset_names_round_trip_and_reject_unknown_values() {
    for preset in ProviderPreset::ALL {
        assert_eq!(ProviderPreset::from_name(preset.as_str()), Some(preset));
        assert_eq!(preset.to_string(), preset.as_str());
        assert_eq!(preset.as_str().parse::<ProviderPreset>(), Ok(preset));
    }
    assert_eq!(
        ProviderPreset::from_name("vertex"),
        Some(ProviderPreset::VertexGemini)
    );
    assert_eq!(ProviderPreset::from_name(" nope "), None);
    assert!("nope".parse::<ProviderPreset>().is_err());
}

#[test]
fn legacy_provider_type_mapping_preserves_existing_presets() {
    let pairs = [
        (ProviderPreset::OpenAi, ProviderType::OpenAiResponses),
        (ProviderPreset::Chatgpt, ProviderType::ChatgptResponses),
        (
            ProviderPreset::VertexGemini,
            ProviderType::GoogleGeminiGenerateContent,
        ),
        (ProviderPreset::OpenRouter, ProviderType::OpenRouter),
        (ProviderPreset::Typesafe, ProviderType::TypesafeEvaluation),
    ];
    for (preset, provider_type) in pairs {
        assert_eq!(preset.legacy_provider_type(), Some(provider_type));
        assert_eq!(
            ProviderPreset::from_legacy_provider_type(provider_type),
            Some(preset)
        );
        assert_eq!(preset.factory_provider_type(), provider_type);
    }
    for preset in [
        ProviderPreset::CommandCode,
        ProviderPreset::OpenCodeGo,
        ProviderPreset::OpenCodeZen,
        ProviderPreset::DeepSeek,
    ] {
        assert_eq!(preset.legacy_provider_type(), None);
        assert_eq!(
            preset.factory_provider_type(),
            ProviderType::OpenAiChatCompletionsCompatible
        );
    }
}

#[test]
fn drivers_parse_and_advertise_only_owned_framing() {
    assert_eq!(ProtocolDriver::ALL.len(), 5);
    for driver in ProtocolDriver::ALL {
        assert_eq!(ProtocolDriver::from_name(driver.as_str()), Some(driver));
        assert_eq!(driver.to_string(), driver.as_str());
        assert_eq!(driver.as_str().parse::<ProtocolDriver>(), Ok(driver));
        assert_eq!(
            driver.supports_native_decisions(),
            driver == ProtocolDriver::DecisionsNative
        );
        assert_eq!(
            driver.supports_generation(),
            driver != ProtocolDriver::DecisionsNative
        );
    }
    assert_eq!(
        ProtocolDriver::from_name("openai_chat_completions"),
        Some(ProtocolDriver::OpenAiChat)
    );
    assert_eq!(ProtocolDriver::from_name("unknown_driver"), None);
    assert!("unknown_driver".parse::<ProtocolDriver>().is_err());
}

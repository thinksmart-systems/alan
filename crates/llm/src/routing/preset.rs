//! First-party provider presets: vendor identity bound to pure drivers.
//!
//! A preset only binds canonical endpoints, a preferred driver, decision
//! endpoints, and a quota strategy. It never owns wire framing.

use std::fmt;

use super::ProtocolDriver;
use crate::factory::ProviderType;

/// One driver endpoint of a preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PresetEndpoint {
    /// Wire protocol spoken at this endpoint.
    pub driver: ProtocolDriver,
    /// Canonical base URL without a trailing slash.
    pub base_url: &'static str,
    /// Path component of [`Self::base_url`], used to compose URLs against a
    /// local mock host without re-declaring preset paths.
    pub path: &'static str,
}

/// How a preset reports quota or balance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresetQuotaStrategy {
    /// An upstream usage/credits endpoint is probed directly.
    Active { usage_url: &'static str },
    /// A usage endpoint may exist; probe failures degrade silently to
    /// passive HTTP status/cooldown tracking plus a local ledger.
    BestEffort { usage_url: &'static str },
    /// No quota endpoint: track `x-ratelimit-*`/`retry-after` headers and
    /// failure cooldowns only. Balance and windows stay `Unknown`.
    Passive,
}

impl PresetQuotaStrategy {
    /// Upstream usage/credits URL when the strategy probes one.
    pub const fn usage_url(self) -> Option<&'static str> {
        match self {
            Self::Active { usage_url } | Self::BestEffort { usage_url } => Some(usage_url),
            Self::Passive => None,
        }
    }

    /// Whether the strategy actively fetches an upstream usage document.
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Active { .. })
    }
}

const OPENAI_ENDPOINTS: &[PresetEndpoint] = &[
    PresetEndpoint {
        driver: ProtocolDriver::OpenAiResponses,
        base_url: "https://api.openai.com/v1",
        path: "/v1",
    },
    PresetEndpoint {
        driver: ProtocolDriver::OpenAiChat,
        base_url: "https://api.openai.com/v1",
        path: "/v1",
    },
    PresetEndpoint {
        driver: ProtocolDriver::DecisionsNative,
        base_url: "https://api.openai.com/v1",
        path: "/v1",
    },
];

const CHATGPT_ENDPOINTS: &[PresetEndpoint] = &[PresetEndpoint {
    driver: ProtocolDriver::OpenAiResponses,
    base_url: "https://api.openai.com/v1",
    path: "/v1",
}];

const VERTEX_GEMINI_ENDPOINTS: &[PresetEndpoint] = &[
    PresetEndpoint {
        driver: ProtocolDriver::GeminiGenerateContent,
        base_url: "https://aiplatform.googleapis.com",
        path: "/v1beta",
    },
    PresetEndpoint {
        driver: ProtocolDriver::DecisionsNative,
        base_url: "https://aiplatform.googleapis.com",
        path: "/v1beta",
    },
];

const OPENROUTER_ENDPOINTS: &[PresetEndpoint] = &[
    PresetEndpoint {
        driver: ProtocolDriver::OpenAiChat,
        base_url: "https://openrouter.ai/api/v1",
        path: "/api/v1",
    },
    PresetEndpoint {
        driver: ProtocolDriver::DecisionsNative,
        base_url: "https://openrouter.ai/api/v1",
        path: "/api/v1",
    },
];

const TYPESAFE_ENDPOINTS: &[PresetEndpoint] = &[PresetEndpoint {
    driver: ProtocolDriver::DecisionsNative,
    base_url: "https://api.typesafe.ai",
    path: "/v1",
}];

const COMMANDCODE_ENDPOINTS: &[PresetEndpoint] = &[
    PresetEndpoint {
        driver: ProtocolDriver::OpenAiChat,
        base_url: "https://api.commandcode.ai/provider/v1",
        path: "/provider/v1",
    },
    PresetEndpoint {
        driver: ProtocolDriver::AnthropicMessages,
        base_url: "https://api.commandcode.ai/provider",
        path: "/provider",
    },
];

const OPENCODE_GO_ENDPOINTS: &[PresetEndpoint] = &[
    PresetEndpoint {
        driver: ProtocolDriver::OpenAiChat,
        base_url: "https://opencode.ai/zen/go/v1",
        path: "/zen/go/v1",
    },
    PresetEndpoint {
        driver: ProtocolDriver::AnthropicMessages,
        base_url: "https://opencode.ai/zen/go",
        path: "/zen/go",
    },
    PresetEndpoint {
        driver: ProtocolDriver::GeminiGenerateContent,
        base_url: "https://opencode.ai/inference/go/v1",
        path: "/inference/go/v1",
    },
];

const OPENCODE_ZEN_ENDPOINTS: &[PresetEndpoint] = &[
    PresetEndpoint {
        driver: ProtocolDriver::OpenAiChat,
        base_url: "https://opencode.ai/zen/v1",
        path: "/zen/v1",
    },
    PresetEndpoint {
        driver: ProtocolDriver::AnthropicMessages,
        base_url: "https://opencode.ai/zen",
        path: "/zen",
    },
    PresetEndpoint {
        driver: ProtocolDriver::DecisionsNative,
        base_url: "https://opencode.ai/zen/v1",
        path: "/zen/v1",
    },
];

const DEEPSEEK_ENDPOINTS: &[PresetEndpoint] = &[PresetEndpoint {
    driver: ProtocolDriver::OpenAiChat,
    base_url: "https://api.deepseek.com/v1",
    path: "/v1",
}];

/// A first-party provider preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProviderPreset {
    /// OpenAI API keys (Responses, Chat Completions, native Decisions).
    OpenAi,
    /// Sign in with ChatGPT managed OAuth over the Responses driver.
    Chatgpt,
    /// Google Cloud Vertex AI Gemini `generateContent`.
    VertexGemini,
    /// OpenRouter.
    OpenRouter,
    /// TypeSafe calibrated Decisions.
    Typesafe,
    /// Command Code (Pro/GOAT+ API access; `$1` Go plan is CLI-only).
    CommandCode,
    /// OpenCode Go subscription (OpenAI/Anthropic/Gemini drivers).
    OpenCodeGo,
    /// OpenCode Zen (free `public` key, paid key, native Decisions).
    OpenCodeZen,
    /// DeepSeek API.
    DeepSeek,
}

impl ProviderPreset {
    /// Every preset in stable display order.
    pub const ALL: [Self; 9] = [
        Self::OpenAi,
        Self::Chatgpt,
        Self::VertexGemini,
        Self::OpenRouter,
        Self::Typesafe,
        Self::CommandCode,
        Self::OpenCodeGo,
        Self::OpenCodeZen,
        Self::DeepSeek,
    ];

    /// Canonical preset id used in account metadata and `/mnt/llm`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Chatgpt => "chatgpt",
            Self::VertexGemini => "vertex_gemini",
            Self::OpenRouter => "openrouter",
            Self::Typesafe => "typesafe",
            Self::CommandCode => "commandcode",
            Self::OpenCodeGo => "opencode_go",
            Self::OpenCodeZen => "opencode_zen",
            Self::DeepSeek => "deepseek",
        }
    }

    /// Resolve a preset id; unknown names return `None`.
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "openai" => Some(Self::OpenAi),
            "chatgpt" => Some(Self::Chatgpt),
            "vertex_gemini" | "vertex" => Some(Self::VertexGemini),
            "openrouter" => Some(Self::OpenRouter),
            "typesafe" => Some(Self::Typesafe),
            "commandcode" | "command_code" => Some(Self::CommandCode),
            "opencode_go" | "opencode-go" => Some(Self::OpenCodeGo),
            "opencode_zen" | "opencode-zen" => Some(Self::OpenCodeZen),
            "deepseek" => Some(Self::DeepSeek),
            _ => None,
        }
    }

    /// Driver endpoints supported by this preset.
    pub const fn endpoints(self) -> &'static [PresetEndpoint] {
        match self {
            Self::OpenAi => OPENAI_ENDPOINTS,
            Self::Chatgpt => CHATGPT_ENDPOINTS,
            Self::VertexGemini => VERTEX_GEMINI_ENDPOINTS,
            Self::OpenRouter => OPENROUTER_ENDPOINTS,
            Self::Typesafe => TYPESAFE_ENDPOINTS,
            Self::CommandCode => COMMANDCODE_ENDPOINTS,
            Self::OpenCodeGo => OPENCODE_GO_ENDPOINTS,
            Self::OpenCodeZen => OPENCODE_ZEN_ENDPOINTS,
            Self::DeepSeek => DEEPSEEK_ENDPOINTS,
        }
    }

    /// Resolve the preset endpoint for a driver, if supported.
    pub fn endpoint(self, driver: ProtocolDriver) -> Option<&'static PresetEndpoint> {
        self.endpoints()
            .iter()
            .find(|endpoint| endpoint.driver == driver)
    }

    /// Whether this preset speaks `driver`.
    pub fn supports_driver(self, driver: ProtocolDriver) -> bool {
        self.endpoint(driver).is_some()
    }

    /// Canonical base URL for a supported driver.
    pub fn base_url(self, driver: ProtocolDriver) -> Option<&'static str> {
        self.endpoint(driver).map(|endpoint| endpoint.base_url)
    }

    /// Path component of the canonical base URL for a supported driver.
    pub fn url_path(self, driver: ProtocolDriver) -> Option<&'static str> {
        self.endpoint(driver).map(|endpoint| endpoint.path)
    }

    /// Driver an account uses when no explicit driver is configured.
    pub const fn preferred_driver(self) -> ProtocolDriver {
        match self {
            Self::OpenAi | Self::Chatgpt => ProtocolDriver::OpenAiResponses,
            Self::VertexGemini => ProtocolDriver::GeminiGenerateContent,
            Self::OpenRouter
            | Self::CommandCode
            | Self::OpenCodeGo
            | Self::OpenCodeZen
            | Self::DeepSeek => ProtocolDriver::OpenAiChat,
            Self::Typesafe => ProtocolDriver::DecisionsNative,
        }
    }

    /// Request header carrying the per-conversation session ID, when required
    /// by this preset's Provider API.
    pub const fn session_id_header(self) -> Option<&'static str> {
        match self {
            Self::CommandCode => Some("CommandCode-Session-Id"),
            Self::OpenAi
            | Self::Chatgpt
            | Self::VertexGemini
            | Self::OpenRouter
            | Self::Typesafe
            | Self::OpenCodeGo
            | Self::OpenCodeZen
            | Self::DeepSeek => None,
        }
    }

    /// Whether the preset exposes a native calibrated Decisions endpoint.
    pub fn supports_native_decisions(self) -> bool {
        self.supports_driver(ProtocolDriver::DecisionsNative)
    }

    /// Quota / balance probing strategy.
    pub const fn quota_strategy(self) -> PresetQuotaStrategy {
        match self {
            Self::OpenRouter => PresetQuotaStrategy::Active {
                usage_url: "https://openrouter.ai/api/v1/credits",
            },
            Self::OpenCodeGo => PresetQuotaStrategy::Active {
                usage_url: "https://opencode.ai/zen/go/v1/usage",
            },
            Self::DeepSeek => PresetQuotaStrategy::Active {
                usage_url: "https://api.deepseek.com/user/balance",
            },
            Self::CommandCode => PresetQuotaStrategy::BestEffort {
                usage_url: "https://api.commandcode.ai/alpha/billing/credits",
            },
            Self::OpenCodeZen => PresetQuotaStrategy::BestEffort {
                usage_url: "https://opencode.ai/console/api/billing/status",
            },
            Self::OpenAi | Self::Chatgpt | Self::VertexGemini | Self::Typesafe => {
                PresetQuotaStrategy::Passive
            }
        }
    }

    /// Official billing/usage console URL for this preset.
    pub const fn console_url(self) -> Option<&'static str> {
        match self {
            Self::OpenAi => Some("https://platform.openai.com/usage"),
            Self::Chatgpt => Some("https://chatgpt.com/settings/usage"),
            Self::VertexGemini => Some("https://console.cloud.google.com/billing"),
            Self::OpenRouter => Some("https://openrouter.ai/settings/credits"),
            Self::Typesafe => Some("https://console.typesafe.ai"),
            Self::CommandCode => Some("https://commandcode.ai/billing"),
            Self::OpenCodeGo | Self::OpenCodeZen => Some("https://opencode.ai/console"),
            Self::DeepSeek => Some("https://platform.deepseek.com/usage"),
        }
    }

    /// Transitional `ProviderType` used to construct a client for this preset.
    ///
    /// Presets without a dedicated legacy adapter reuse the compatible OpenAI
    /// Chat driver until Slice 3/4 introduce account-owned adapters.
    pub const fn factory_provider_type(self) -> ProviderType {
        match self {
            Self::OpenAi => ProviderType::OpenAiResponses,
            Self::Chatgpt => ProviderType::ChatgptResponses,
            Self::VertexGemini => ProviderType::GoogleGeminiGenerateContent,
            Self::OpenRouter => ProviderType::OpenRouter,
            Self::Typesafe => ProviderType::TypesafeEvaluation,
            Self::CommandCode | Self::OpenCodeGo | Self::OpenCodeZen | Self::DeepSeek => {
                ProviderType::OpenAiChatCompletionsCompatible
            }
        }
    }

    /// Legacy `ProviderType` identity, present only for presets that predate
    /// the driver/preset split.
    pub const fn legacy_provider_type(self) -> Option<ProviderType> {
        match self {
            Self::OpenAi => Some(ProviderType::OpenAiResponses),
            Self::Chatgpt => Some(ProviderType::ChatgptResponses),
            Self::VertexGemini => Some(ProviderType::GoogleGeminiGenerateContent),
            Self::OpenRouter => Some(ProviderType::OpenRouter),
            Self::Typesafe => Some(ProviderType::TypesafeEvaluation),
            Self::CommandCode | Self::OpenCodeGo | Self::OpenCodeZen | Self::DeepSeek => None,
        }
    }

    /// Preset for a legacy `ProviderType`, when one exists.
    pub const fn from_legacy_provider_type(provider_type: ProviderType) -> Option<Self> {
        match provider_type {
            ProviderType::OpenAiResponses => Some(Self::OpenAi),
            ProviderType::ChatgptResponses => Some(Self::Chatgpt),
            ProviderType::GoogleGeminiGenerateContent => Some(Self::VertexGemini),
            ProviderType::OpenRouter => Some(Self::OpenRouter),
            ProviderType::TypesafeEvaluation => Some(Self::Typesafe),
            ProviderType::OpenAiChatCompletions
            | ProviderType::OpenAiChatCompletionsCompatible
            | ProviderType::AnthropicMessages => None,
        }
    }
}

impl fmt::Display for ProviderPreset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Error returned when parsing an unknown preset id (including retired ones).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownProviderPreset(pub String);

impl fmt::Display for UnknownProviderPreset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unknown provider preset `{}`", self.0)
    }
}

impl std::error::Error for UnknownProviderPreset {}

impl std::str::FromStr for ProviderPreset {
    type Err = UnknownProviderPreset;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::from_name(value).ok_or_else(|| UnknownProviderPreset(value.to_string()))
    }
}

/// Official billing console URL for direct Anthropic API accounts.
pub const ANTHROPIC_CONSOLE_URL: &str = "https://console.anthropic.com/settings/billing";

/// Official billing console URL for direct Anthropic API accounts.
pub const fn anthropic_console_url() -> &'static str {
    ANTHROPIC_CONSOLE_URL
}

/// Resolve an official billing/usage console URL for a preset, driver, or known custom host.
pub fn console_url_for(
    preset: Option<ProviderPreset>,
    driver: ProtocolDriver,
    base_url: Option<&str>,
) -> Option<&'static str> {
    if let Some(preset) = preset {
        return preset.console_url();
    }
    let trimmed_base = base_url.map(str::trim).filter(|base| !base.is_empty());
    if let Some(base) = trimmed_base {
        let parsed = reqwest::Url::parse(base).ok()?;
        let host = parsed.host_str()?;
        if host.eq_ignore_ascii_case("api.anthropic.com") {
            return Some(ANTHROPIC_CONSOLE_URL);
        }
        if host.eq_ignore_ascii_case("api.moonshot.cn") {
            return Some("https://platform.moonshot.cn/console/account");
        }
        if host.eq_ignore_ascii_case("api.moonshot.ai") {
            return Some("https://platform.moonshot.ai/console/account");
        }
        if host.eq_ignore_ascii_case("api.siliconflow.cn") {
            return Some("https://cloud.siliconflow.cn/expensebill");
        }
        if host.eq_ignore_ascii_case("api.siliconflow.com") {
            return Some("https://cloud.siliconflow.com/expensebill");
        }
        return None;
    }
    if driver == ProtocolDriver::AnthropicMessages {
        return Some(ANTHROPIC_CONSOLE_URL);
    }
    None
}

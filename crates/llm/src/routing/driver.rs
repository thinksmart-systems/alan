//! Pure wire-protocol drivers implemented by `alan-llm` adapters.

use std::fmt;

/// A wire protocol spoken by an `alan-llm` adapter.
///
/// Drivers are vendor-neutral: they know request/response framing, streaming
/// envelopes, and tool/decision encodings, never a vendor identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProtocolDriver {
    /// OpenAI Responses API (`/responses`, server-managed state).
    OpenAiResponses,
    /// OpenAI Chat Completions API (`/chat/completions`).
    OpenAiChat,
    /// Anthropic Messages API (`/v1/messages`).
    AnthropicMessages,
    /// Gemini `generateContent` / `streamGenerateContent`.
    GeminiGenerateContent,
    /// Native calibrated Decisions endpoint (`decisions.v1`).
    DecisionsNative,
}

impl ProtocolDriver {
    /// Every driver in stable display order.
    pub const ALL: [Self; 5] = [
        Self::OpenAiResponses,
        Self::OpenAiChat,
        Self::AnthropicMessages,
        Self::GeminiGenerateContent,
        Self::DecisionsNative,
    ];

    /// Canonical driver id used in `/mnt/llm/drivers/<driver>` and config.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenAiResponses => "openai_responses",
            Self::OpenAiChat => "openai_chat",
            Self::AnthropicMessages => "anthropic_messages",
            Self::GeminiGenerateContent => "gemini_generate_content",
            Self::DecisionsNative => "decisions_native",
        }
    }

    /// Resolve a canonical id (plus the historical `openai_chat_completions`
    /// alias) to a driver. Vendor preset names never resolve here.
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "openai_responses" => Some(Self::OpenAiResponses),
            "openai_chat" | "openai_chat_completions" => Some(Self::OpenAiChat),
            "anthropic_messages" => Some(Self::AnthropicMessages),
            "gemini_generate_content" => Some(Self::GeminiGenerateContent),
            "decisions_native" => Some(Self::DecisionsNative),
            _ => None,
        }
    }

    /// Whether this driver produces assistant generation (text, tools, stream).
    pub const fn supports_generation(self) -> bool {
        !matches!(self, Self::DecisionsNative)
    }

    /// Whether this driver produces native calibrated Decisions.
    pub const fn supports_native_decisions(self) -> bool {
        matches!(self, Self::DecisionsNative)
    }
}

impl fmt::Display for ProtocolDriver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Error returned when parsing an unknown protocol driver id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownProtocolDriver(pub String);

impl fmt::Display for UnknownProtocolDriver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unknown protocol driver `{}`", self.0)
    }
}

impl std::error::Error for UnknownProtocolDriver {}

impl std::str::FromStr for ProtocolDriver {
    type Err = UnknownProtocolDriver;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::from_name(value).ok_or_else(|| UnknownProtocolDriver(value.to_string()))
    }
}

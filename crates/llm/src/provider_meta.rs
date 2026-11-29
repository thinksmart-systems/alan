//! Lightweight shared provider constants and metadata parsers.
//!
//! Kept free of heavy HTTP/SDK dependencies so crates depending on `alan-llm`
//! with minimal features can still inspect provider configuration defaults.

/// Canonical reasoning-effort name to provider wire value; `None` omits the field.
pub type ReasoningEffortMap = std::collections::BTreeMap<String, Option<String>>;

/// Default OpenRouter API base URL.
pub const OPENROUTER_BASE_URL: &str = "https://openrouter.ai/api/v1";

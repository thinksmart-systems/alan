//! Lightweight shared provider constants and metadata parsers.
//!
//! Kept free of heavy HTTP/SDK dependencies so crates depending on `alan-llm`
//! with minimal features can still inspect provider configuration defaults.

/// Canonical reasoning-effort name to provider wire value; `None` omits the field.
pub type ReasoningEffortMap = std::collections::BTreeMap<String, Option<String>>;

/// Default OpenRouter API base URL.
pub const OPENROUTER_BASE_URL: &str = "https://openrouter.ai/api/v1";

pub(crate) fn is_deepseek_v41_flash(model: &str) -> bool {
    matches!(
        model,
        "deepseek/deepseek-v4.1-flash" | "deepseek-v4.1-flash"
    )
}

/// Known maximum output tokens for models whose ceiling is below modern defaults.
///
/// Returns `None` for unknown or high-ceiling models so adapters forward caller budgets unchanged.
pub(crate) fn known_model_max_output_tokens(model: &str) -> Option<i32> {
    let lower = model.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    let slug = lower.rsplit('/').next().unwrap_or(&lower);
    let slug = slug.split(':').next().unwrap_or(slug);
    if slug.is_empty() {
        return None;
    }
    let normalized = slug.replace('.', "-");
    if normalized.contains("claude-opus-4-6") {
        Some(128_000)
    } else if normalized.contains("claude-sonnet-4-6")
        || normalized.contains("claude-opus-4-5")
        || normalized.contains("claude-sonnet-4-5")
        || normalized.contains("claude-haiku-4-5")
        || normalized.contains("claude-sonnet-4")
        || normalized.contains("claude-3-7-sonnet")
    {
        Some(64_000)
    } else if normalized.contains("claude-opus-4") {
        Some(32_000)
    } else if normalized.contains("claude-3-5-") {
        Some(8_192)
    } else if normalized.contains("claude-3-") || slug == "gpt-4o-2024-05-13" {
        Some(4_096)
    } else if slug.starts_with("gpt-4o") {
        Some(16_384)
    } else if slug == "gpt-4.1" || slug.starts_with("gpt-4.1-") {
        Some(32_768)
    } else if slug == "gpt-4" || slug.starts_with("gpt-4-") || slug.starts_with("gpt-3.5") {
        Some(4_096)
    } else if slug == "deepseek-chat"
        || slug.starts_with("deepseek-chat-v3")
        || slug == "deepseek-v3"
        || slug.starts_with("deepseek-v3-")
        || slug.starts_with("deepseek-v3.")
    {
        Some(8_192)
    } else if let Some(version) = crate::gemini_catalog::parse_gemini_version(slug) {
        if version.major < 2 || (version.major == 2 && version.minor == 0) {
            Some(8_192)
        } else if version.major == 2 || version.major == 3 {
            Some(65_536)
        } else {
            None
        }
    } else {
        None
    }
}

/// Clamp `max_tokens` to the known output ceiling for `model`, when one is defined.
#[cfg_attr(
    not(any(
        feature = "provider-openai",
        feature = "provider-openrouter",
        feature = "provider-vertex",
        feature = "provider-anthropic-adapter",
        test
    )),
    allow(dead_code)
)]
pub(crate) fn clamp_model_max_output_tokens(model: &str, max_tokens: i32) -> i32 {
    known_model_max_output_tokens(model).map_or(max_tokens, |limit| max_tokens.min(limit))
}

/// Whether the selected binding can request a checkpoint without thinking tokens.
pub fn supports_non_reasoning_checkpoint(provider: &str, model: &str) -> bool {
    provider == "openai_chat_completions_compatible" && is_deepseek_v41_flash(model)
}

/// Estimated excess in the default text heuristic for an elective checkpoint.
/// The independent hard context limit must continue using the full estimate.
pub fn elective_text_token_discount(model: &str, text: &str) -> usize {
    if !is_deepseek_v41_flash(model) || text.len() < 20 * 3 {
        return 0;
    }
    let mut han = 0;
    let mut chars = 0;
    let mut excess = 0usize;
    for ch in text.chars() {
        chars += 1;
        // Extended CJK and supplementary characters can cost multiple
        // tokens each. Keep the conservative estimate for mixed inputs.
        if matches!(ch, '\u{3400}'..='\u{4dbf}' | '\u{10000}'..=char::MAX) {
            return 0;
        }
        if !ch.is_ascii() {
            han += usize::from(('一'..='鿿').contains(&ch));
            // The generic estimator charges five quarter-tokens per
            // non-ASCII character. Compare with its UTF-8 size instead.
            excess += 5 - ch.len_utf8();
        }
    }
    if han < 20 || han * 10 < chars * 3 {
        return 0;
    }
    // Retain 1/16 headroom above bytes/4 for elective pressure. Round
    // the discount down (calibrated against offline CJK token corpus).
    excess.saturating_sub(text.len().div_ceil(16)) / 4
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoint_controls_depend_on_the_binding_but_text_calibration_follows_the_model() {
        let chat = "openai_chat_completions_compatible";
        let text = "核".repeat(128);
        for model in ["deepseek/deepseek-v4.1-flash", "deepseek-v4.1-flash"] {
            assert!(supports_non_reasoning_checkpoint(chat, model));
            assert!(!supports_non_reasoning_checkpoint(
                "openai_responses",
                model
            ));
            assert_eq!(elective_text_token_discount(model, &text), 58);
            for suffix in ["㐀", "𠀀"] {
                assert_eq!(
                    elective_text_token_discount(model, &format!("{text}{suffix}")),
                    0
                );
            }
            assert_eq!(elective_text_token_discount(model, &"核".repeat(19)), 0);
            assert_eq!(
                elective_text_token_discount(model, &format!("{text}{}", "x".repeat(300))),
                0
            );
        }
        assert!(!supports_non_reasoning_checkpoint(chat, "other"));
        assert_eq!(elective_text_token_discount("other", &text), 0);
    }

    #[test]
    fn known_model_max_output_tokens_strips_openrouter_tags_and_covers_capped_models() {
        assert_eq!(
            known_model_max_output_tokens("deepseek/deepseek-chat:free"),
            Some(8_192)
        );
        assert_eq!(
            known_model_max_output_tokens("deepseek/deepseek-chat-v3-0324:free"),
            Some(8_192)
        );
        assert_eq!(
            known_model_max_output_tokens("deepseek/deepseek-chat-v3.1:nitro"),
            Some(8_192)
        );
        assert_eq!(
            known_model_max_output_tokens("deepseek/deepseek-v3:online"),
            Some(8_192)
        );
        assert_eq!(
            known_model_max_output_tokens("openai/gpt-4o-2024-05-13"),
            Some(4_096)
        );
        assert_eq!(
            known_model_max_output_tokens("openai/gpt-4o-2024-05-13:online"),
            Some(4_096)
        );
        assert_eq!(
            known_model_max_output_tokens("openai/gpt-4o:free"),
            Some(16_384)
        );
        assert_eq!(
            known_model_max_output_tokens("openai/gpt-4.1:nitro"),
            Some(32_768)
        );
        assert_eq!(
            known_model_max_output_tokens("google/gemini-2.0-flash:free"),
            Some(8_192)
        );
        assert_eq!(
            known_model_max_output_tokens("anthropic/claude-3.5-sonnet:beta"),
            Some(8_192)
        );
        assert_eq!(
            clamp_model_max_output_tokens("deepseek/deepseek-chat-v3-0324:free", 65_536),
            8_192
        );
        assert_eq!(
            clamp_model_max_output_tokens("openai/gpt-4o-2024-05-13:online", 65_536),
            4_096
        );
        assert_eq!(
            known_model_max_output_tokens("deepseek/deepseek-v4-flash:free"),
            None
        );
        assert_eq!(known_model_max_output_tokens(":free"), None);
    }
}

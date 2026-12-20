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

/// Whether the selected binding can request a checkpoint without thinking tokens.
pub fn supports_non_reasoning_checkpoint(provider: &str, model: &str) -> bool {
    provider == "openai_chat_completions_compatible" && is_deepseek_v41_flash(model)
}

/// Estimated excess in the default text heuristic for an elective checkpoint.
/// The independent hard context limit must continue using the full estimate.
pub fn elective_text_token_discount(model: &str, text: &str) -> usize {
    if !is_deepseek_v41_flash(model) || text.len() < 128 * 3 {
        return 0;
    }
    let han = text.chars().filter(|ch| ('一'..='鿿').contains(ch)).count();
    if han >= 128 && han * 10 >= text.chars().count() * 3 {
        // 10/8 -> 7/8 tokens per Han character, rounding the discount down.
        // Reproduce with scripts/harness/chinese_tokens.py.
        han * 3 / 8
    } else {
        0
    }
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
            assert_eq!(elective_text_token_discount(model, &text), 48);
            assert_eq!(elective_text_token_discount(model, &"核".repeat(127)), 0);
            assert_eq!(
                elective_text_token_discount(model, &format!("{text}{}", "x".repeat(300))),
                0
            );
        }
        assert!(!supports_non_reasoning_checkpoint(chat, "other"));
        assert_eq!(elective_text_token_discount("other", &text), 0);
    }
}

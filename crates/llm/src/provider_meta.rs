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
    // the discount down. See scripts/harness/chinese_tokens.py.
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
}

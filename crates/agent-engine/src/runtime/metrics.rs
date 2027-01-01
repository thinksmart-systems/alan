//! Bounded observations from a single Agent Process. No prompts, account
//! details, tool arguments, provider text or private task identifiers.
pub use alan_agent_protocol::{UiActivityState, UiBudgetSnapshot};

#[derive(Debug, Clone)]
pub enum Observation {
    Activity(UiActivityState),
    Budget(UiBudgetSnapshot),
    /// Actual backend from the completed command's Process observation.
    CommandBackend(String),
    /// One generation. A provider may report neither usage nor cost.
    Generation {
        input: Option<u64>,
        output: Option<u64>,
        cost_usd: Option<f64>,
        context_window: Option<u64>,
    },
}

impl Observation {
    pub(crate) fn generation(usage: Option<&alan_llm::TokenUsage>, window: u64) -> Self {
        Self::Generation {
            input: usage.and_then(|u| u64::try_from(u.prompt_tokens).ok()),
            output: usage.and_then(|u| u64::try_from(u.completion_tokens).ok()),
            cost_usd: usage
                .and_then(|u| u.cost_usd)
                .filter(|v| v.is_finite() && *v >= 0.0),
            context_window: (window > 0).then_some(window),
        }
    }
}

pub(crate) type Sink = std::sync::Arc<dyn Fn(Observation) + Send + Sync>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absence_and_bad_counters_never_become_measured_zeroes() {
        let mut report = alan_llm::TokenUsage {
            prompt_tokens: 0,
            completion_tokens: -1,
            cost_usd: Some(f64::NAN),
            ..Default::default()
        };
        assert!(matches!(
            Observation::generation(None, 0),
            Observation::Generation {
                input: None,
                output: None,
                cost_usd: None,
                context_window: None
            }
        ));
        assert!(matches!(
            Observation::generation(Some(&report), 4096),
            Observation::Generation {
                input: Some(0),
                output: None,
                cost_usd: None,
                context_window: Some(4096)
            }
        ));
        report.cost_usd = Some(0.0);
        assert!(matches!(
            Observation::generation(Some(&report), 0),
            Observation::Generation {
                cost_usd: Some(0.0),
                ..
            }
        ));
    }
}

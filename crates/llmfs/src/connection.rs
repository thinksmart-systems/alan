//! A callable Connection: one provider behind an async lock, with metering.
//!
//! A `Connection` is the unit behind `accounts/<account>/call/<model>`. It owns
//! the provider instance, its capability matrix, per-Connection limits, and the
//! live model catalog. Pools compose several Connections.

use std::sync::Mutex as StdMutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use alan_ap::ErrorCode;
use alan_llm::{CalibrationKind, LlmProvider, ProviderCapabilities, ProviderModel};
use tokio::sync::Mutex as AsyncMutex;

use crate::ConnectionLimits;
use crate::render_json_doc;

/// Kind of operation allocated under a callable Connection.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OperationKind {
    Generation,
    Evaluation,
    Decision,
}

impl OperationKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Generation => "generation",
            Self::Evaluation => "choice.v1",
            Self::Decision => "decision.v1",
        }
    }
}

/// A callable connection: a provider behind an async lock so a Generation can
/// hold it across `generate_stream`.
pub(crate) struct Connection {
    pub(crate) provider: AsyncMutex<Box<dyn LlmProvider>>,
    pub(crate) provider_name: String,
    pub(crate) model: Option<String>,
    pub(crate) credential_ref: Option<String>,
    pub(crate) capabilities: ProviderCapabilities,
    pub(crate) choice_evaluation: bool,
    pub(crate) decisions_supported: bool,
    pub(crate) decision_calibration: Option<CalibrationKind>,
    pub(crate) generation_supported: bool,
    limits: ConnectionLimits,
    live_models: StdMutex<Option<Vec<ProviderModel>>>,
    models_version: AtomicU32,
    pub(crate) meter: Meter,
}

#[derive(Default)]
pub(crate) struct Meter {
    evaluation_starts: AtomicU64,
    decision_starts: AtomicU64,
    generation_starts: AtomicU64,
    total_tokens: AtomicU64,
    meter_version: AtomicU32,
}

impl Connection {
    pub(crate) fn new(
        provider_name: String,
        model: Option<String>,
        credential_ref: Option<String>,
        capabilities: ProviderCapabilities,
        limits: ConnectionLimits,
        provider: Box<dyn LlmProvider>,
    ) -> Self {
        let decisions_supported = provider.supports_decisions();
        let decision_calibration = decisions_supported
            .then(|| provider.decision_calibration())
            .flatten();
        Self {
            choice_evaluation: provider.supports_choice_evaluation(),
            decisions_supported,
            decision_calibration,
            generation_supported: provider.supports_generation(),
            provider: AsyncMutex::new(provider),
            provider_name,
            model,
            credential_ref,
            capabilities,
            limits,
            live_models: StdMutex::new(None),
            models_version: AtomicU32::new(0),
            meter: Meter::default(),
        }
    }

    pub(crate) fn set_live_models(&self, models: Option<Vec<ProviderModel>>) {
        *crate::lock_unpoisoned(&self.live_models) = models;
        self.models_version.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn live_models(&self) -> Option<Vec<ProviderModel>> {
        crate::lock_unpoisoned(&self.live_models).clone()
    }

    pub(crate) fn models_version(&self) -> u32 {
        self.models_version.load(Ordering::Relaxed)
    }

    pub(crate) fn supports(&self, kind: OperationKind) -> bool {
        match kind {
            OperationKind::Generation => self.generation_supported,
            OperationKind::Evaluation => self.choice_evaluation,
            OperationKind::Decision => self.decisions_supported,
        }
    }

    pub(crate) fn try_reserve(&self, kind: OperationKind) -> Result<(), ErrorCode> {
        if !self.supports(kind) {
            return Err(ErrorCode::Unsupported);
        }
        self.meter.reserve(kind, self.limits)
    }

    pub(crate) fn meter_doc(&self, connection: &str, retry_after_secs: Option<u64>) -> String {
        render_json_doc(serde_json::json!({
            "version": 1,
            "connection": connection,
            "retry_after_secs": retry_after_secs,
            "limits": {
                "max_generations": self.limits.max_generations,
                "max_evaluations": self.limits.max_evaluations,
                "max_decisions": self.limits.max_decisions,
            },
            "meter": self.meter.snapshot(),
        }))
    }
}

impl Meter {
    pub(crate) fn reserve(
        &self,
        kind: OperationKind,
        limits: ConnectionLimits,
    ) -> Result<(), ErrorCode> {
        let (starts, max) = match kind {
            OperationKind::Generation => (&self.generation_starts, limits.max_generations),
            OperationKind::Evaluation => (&self.evaluation_starts, limits.max_evaluations),
            OperationKind::Decision => (&self.decision_starts, limits.max_decisions),
        };
        starts
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                if max.is_some_and(|max| current >= max) {
                    None
                } else {
                    current.checked_add(1)
                }
            })
            .map_err(|_| ErrorCode::NoAccess)?;
        self.meter_version.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    pub(crate) fn record_token_delta(&self, delta: u64) {
        if delta == 0 {
            return;
        }
        self.total_tokens.fetch_add(delta, Ordering::Relaxed);
        self.meter_version.fetch_add(1, Ordering::Relaxed);
    }

    /// Total tokens metered for this Connection (test/diagnostic accessor).
    #[cfg(test)]
    pub(crate) fn total_tokens(&self) -> u64 {
        self.total_tokens.load(Ordering::Relaxed)
    }

    pub(crate) fn meter_version(&self) -> u32 {
        self.meter_version.load(Ordering::Relaxed)
    }

    pub(crate) fn snapshot(&self) -> serde_json::Value {
        serde_json::json!({
            "generation_starts": self.generation_starts.load(Ordering::Relaxed),
            "evaluation_starts": self.evaluation_starts.load(Ordering::Relaxed),
            "decision_starts": self.decision_starts.load(Ordering::Relaxed),
            "total_tokens": self.total_tokens.load(Ordering::Relaxed),
            "total_cost_microusd": null,
            "currency": "USD",
        })
    }
}

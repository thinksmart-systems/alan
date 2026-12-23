//! Safe Process-local model observation contract. No Connection restore revision or secrets.
use crate::{ReasoningControls, ReasoningEffort, UI_SURFACE_VERSION};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UiProfileModelCatalog {
    pub profile: String,
    pub provider: String,
    pub models: Vec<UiModelChoice>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UiPoolChoice {
    pub pool: String,
    pub strategy: String,
    pub candidates: usize,
    #[serde(default)]
    pub cross_model_fallback: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UiModelCatalog {
    pub profile: String,
    pub models: Vec<UiModelChoice>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<UiProfileModelCatalog>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pools: Vec<UiPoolChoice>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UiModelChoice {
    pub model: String,
    #[serde(default)]
    pub supported_reasoning_efforts: Vec<ReasoningEffort>,
    #[serde(default)]
    pub default_reasoning_effort: Option<ReasoningEffort>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UiModelBinding {
    pub profile: String,
    pub provider: String,
    pub model: String,
    pub reasoning: ReasoningControls,
    pub control_source: UiModelControlSource,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiModelControlSource {
    TurnOverride,
    AgentMachineOverride,
    AgentConfig,
    ModelDefault,
    ProviderDefault,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UiAdmittedModel {
    pub submission_id: String,
    /// None means legacy or unavailable capture, not launch defaults.
    pub binding: Option<UiModelBinding>,
}

/// Account, model, pool, and fallback provenance reported by llmfs for the last ordinary generation.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(deny_unknown_fields)]
pub struct UiGenerationProvenance {
    pub actual_account: String,
    pub actual_model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_pool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_from_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_from_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UiModelSnapshot {
    pub version: u16,
    /// Monotonic only within process_path. Not a Connection revision.
    pub publication_version: u64,
    pub process_path: String,
    pub known: bool,
    pub catalog: Option<UiModelCatalog>,
    pub selected_next: Option<UiModelBinding>,
    pub active: Option<UiModelBinding>,
    pub admitted: Vec<UiAdmittedModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_generation: Option<UiGenerationProvenance>,
}
impl Default for UiModelSnapshot {
    fn default() -> Self {
        Self {
            version: UI_SURFACE_VERSION,
            publication_version: 0,
            process_path: String::new(),
            known: false,
            catalog: None,
            selected_next: None,
            active: None,
            admitted: Vec::new(),
            last_generation: None,
        }
    }
}
impl UiModelSnapshot {
    pub fn is_valid(&self) -> bool {
        self.version == UI_SURFACE_VERSION
            && (!self.known
                || (self.publication_version > 0 && self.process_path.starts_with("/proc/")))
    }
    /// Reject older observations only within the same Process; recovery has a new owner.
    pub fn supersedes(&self, previous: &Self) -> bool {
        self.is_valid()
            && self.known
            && (self.process_path != previous.process_path
                || self.publication_version >= previous.publication_version)
    }
}

//! `/mnt/llm/drivers/<driver>/{capabilities,status}`: pure protocol driver introspection.
//!
//! Drivers are vendor-neutral wire protocols (ADR-0065 §1). They are
//! introspect-only: no account, model, or credential lives here, so a caller can
//! never start a Generation from a driver directory.

use alan_llm::{
    CalibrationKind, ProviderCapabilities,
    factory::ProviderType,
    routing::{ProtocolDriver, ProviderPreset},
};

use crate::render_json_doc;

/// Every known driver id, sorted.
pub(crate) fn known_driver_names() -> Vec<String> {
    let mut names: Vec<String> = ProtocolDriver::ALL
        .iter()
        .map(|driver| driver.as_str().to_string())
        .collect();
    names.sort();
    names
}

/// Resolve a driver id, accepting the historical `openai_chat_completions` alias.
pub(crate) fn driver_for_name(name: &str) -> Option<ProtocolDriver> {
    ProtocolDriver::from_name(name)
}

/// A representative legacy `ProviderType` used to project a capability matrix.
fn representative_provider_type(driver: ProtocolDriver) -> ProviderType {
    match driver {
        ProtocolDriver::OpenAiResponses => ProviderType::OpenAiResponses,
        ProtocolDriver::OpenAiChat => ProviderType::OpenAiChatCompletions,
        ProtocolDriver::AnthropicMessages => ProviderType::AnthropicMessages,
        ProtocolDriver::GeminiGenerateContent => ProviderType::GoogleGeminiGenerateContent,
        ProtocolDriver::DecisionsNative => ProviderType::TypesafeEvaluation,
    }
}

/// Capability matrix for a driver.
pub(crate) fn driver_capabilities(driver: ProtocolDriver) -> ProviderCapabilities {
    representative_provider_type(driver).capabilities()
}

/// Presets that speak a driver, sorted.
fn presets_for_driver(driver: ProtocolDriver) -> Vec<&'static str> {
    let mut presets: Vec<&'static str> = ProviderPreset::ALL
        .iter()
        .filter(|preset| preset.supports_driver(driver))
        .map(|preset| preset.as_str())
        .collect();
    presets.sort_unstable();
    presets
}

/// `drivers/<driver>/capabilities` document.
pub(crate) fn driver_capabilities_doc(driver: ProtocolDriver) -> String {
    let capabilities = driver_capabilities(driver);
    render_json_doc(serde_json::json!({
        "version": 1,
        "driver": driver.as_str(),
        "capabilities": capabilities,
        "generation": driver.supports_generation(),
        "decisions": {
            "v1": driver.supports_native_decisions(),
            "calibration": driver
                .supports_native_decisions()
                .then_some(CalibrationKind::Calibrated),
        },
        "presets": presets_for_driver(driver),
    }))
}

/// `drivers/<driver>/status` document.
pub(crate) fn driver_status_doc(driver: ProtocolDriver) -> String {
    render_json_doc(serde_json::json!({
        "version": 1,
        "driver": driver.as_str(),
        "status": "available",
        // A driver is never callable on its own: it has no account or credential.
        "callable": false,
        "supports_generation": driver.supports_generation(),
        "supports_native_decisions": driver.supports_native_decisions(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn driver_names_are_sorted_and_complete() {
        let names = known_driver_names();
        assert_eq!(names.len(), ProtocolDriver::ALL.len());
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted);
        assert!(names.contains(&"openai_responses".to_string()));
        assert!(names.contains(&"decisions_native".to_string()));
    }

    #[test]
    fn capabilities_doc_is_not_callable() {
        let doc: serde_json::Value =
            serde_json::from_str(&driver_capabilities_doc(ProtocolDriver::OpenAiResponses))
                .unwrap();
        assert_eq!(doc["driver"], "openai_responses");
        assert_eq!(doc["generation"], true);
        // A generation driver is not a native decisions endpoint.
        assert_eq!(doc["decisions"]["v1"], false);
        assert_eq!(doc["decisions"]["calibration"], serde_json::Value::Null);
    }

    #[test]
    fn decisions_driver_reports_native_calibration() {
        let doc: serde_json::Value =
            serde_json::from_str(&driver_capabilities_doc(ProtocolDriver::DecisionsNative))
                .unwrap();
        assert_eq!(doc["generation"], false);
        assert_eq!(doc["decisions"]["v1"], true);
        assert_eq!(doc["decisions"]["calibration"], "calibrated");
    }

    #[test]
    fn status_doc_never_callable() {
        let doc: serde_json::Value =
            serde_json::from_str(&driver_status_doc(ProtocolDriver::DecisionsNative)).unwrap();
        assert_eq!(doc["callable"], false);
        assert_eq!(doc["supports_generation"], false);
        assert_eq!(doc["supports_native_decisions"], true);
    }
}

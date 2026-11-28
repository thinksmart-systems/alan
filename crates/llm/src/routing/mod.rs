//! Pure protocol drivers and first-party provider presets (ADR-0064).
//!
//! `ProtocolDriver` owns wire framing and nothing vendor-specific.
//! `ProviderPreset` binds one or more drivers to canonical base URLs, decision
//! endpoints, and quota strategies. Preset code must never duplicate driver
//! framing, and driver code must never branch on a preset.
//!
//! Magpie is retired: [`ProviderPreset::from_name`] rejects `"magpie"` so no
//! caller can route to a hidden compatibility client.

mod driver;
mod preset;

pub use driver::{ProtocolDriver, UnknownProtocolDriver};
pub use preset::{PresetEndpoint, PresetQuotaStrategy, ProviderPreset, UnknownProviderPreset};

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

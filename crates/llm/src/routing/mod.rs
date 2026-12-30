//! Pure protocol drivers and first-party provider presets (ADR-0065).
//!
//! `ProtocolDriver` owns wire framing and nothing vendor-specific.
//! `ProviderPreset` binds one or more drivers to canonical base URLs, decision
//! endpoints, and quota strategies. Preset code must never duplicate driver
//! framing, and driver code must never branch on a preset.

mod driver;
mod preset;

pub use driver::{ProtocolDriver, UnknownProtocolDriver};
pub use preset::{
    ANTHROPIC_CONSOLE_URL, PresetEndpoint, PresetQuotaStrategy, ProviderPreset,
    UnknownProviderPreset, anthropic_console_url, console_url_for,
};

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

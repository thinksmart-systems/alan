//! AlanOS native compositor core (`alan-comp`, ADR-0076).
//!
//! Standalone crate outside Alan's root workspace linking strictly [`alan_ap`] and
//! [`alan_sysfs`]. Provides:
//! - [`config`]: Validated, symlink-safe layered TOML configuration and built-in non-removable
//!   AlanOS keybindings.
//! - [`layout`]: Deterministic continuous horizontal tiling layout engine across logical outputs.
//! - [`state`]: In-process [`alan_sysfs::SysCompositorBackend`] exposing all five compositor
//!   `/mnt/sys/{win,security,input,clipboard,display}` domains plus typed [`CompositorCommand`]
//!   notifications for future Wayland/DRM backends.

pub mod boot;
pub mod command;
pub mod config;
pub mod layout;
#[cfg(target_os = "linux")]
pub mod smithay;
pub mod state;

pub use boot::{
    BACKDROP_CLEAR_RGBA, DEFAULT_PLYMOUTH_PID_PATH, GreeterLaunchSpec, PlymouthHandover,
};
pub use command::{CompositorCommand, CompositorCommandReceiver};
pub use config::{
    AlanCompConfig, BUILTIN_KEYBINDINGS, BuiltinKeybinding, DEFAULT_SYSTEM_CONFIG_PATH,
    InputConfig, KeyAction, KeyCombo, KeyModifiers, KeybindingsConfig, LayoutConfig,
    USER_CONFIG_REL_PATH, lookup_builtin_keybinding,
};
pub use layout::{
    ColumnLayout, ExclusiveInsets, LayoutEngine, OutputConfig, OutputStrip, WindowInput,
};
pub use state::{
    ALAN_COMP_MVP_SECURE_INPUT_REASON, AlanCompBackend, DEFAULT_HEADLESS_HEIGHT,
    DEFAULT_HEADLESS_OUTPUT, DEFAULT_HEADLESS_REFRESH_MHZ, DEFAULT_HEADLESS_WIDTH,
};

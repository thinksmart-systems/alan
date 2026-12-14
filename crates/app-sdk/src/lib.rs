//! Thin Plan 9 / `aP` SDK for vertical Alan Apps (ADR-0069).
//!
//! `alan-app-sdk` replaces heavy in-process `EmbeddedAlan` linking with
//! bidirectional `aP` Unix-socket decoupling:
//!
//! 1. **Export (`App -> Alan`)**: serve an app's [`alan_ap::FileServer`] over a
//!    private local Unix domain socket with peer UID verification via
//!    [`serve_fileserver_unix`].
//! 2. **Attach (`App -> alan host serve`)**: discover `alan` (`system -> bundled`),
//!    spawn a lifecycle-bound foreground `alan host serve` child process with
//!    isolated per-app state (`--app-id` / `--state-dir`) and shared global
//!    credentials, and attach over `namespace.ap.sock` (`AgentActorView::Client`)
//!    via [`AlanRuntime`], [`AlanAppClient`], and [`AppEventStream`].
//!
//! This crate depends **only** on [`alan_ap`] among Alan workspace crates.

pub mod ap_client;
pub mod discovery;
pub mod events;
pub mod export;
pub mod runtime;

pub use alan_ap;
pub use ap_client::{ApClient, ApTail};
pub use discovery::{AlanBinary, AlanBinarySource, discover_alan_binary};
pub use events::{AppEvent, AppEventStream};
pub use export::{ExportServerHandle, serve_fileserver_unix};
pub use runtime::{
    AlanAppClient, AlanRuntime, AlanRuntimeConfig, ExternalMountSpec, InstanceReadyInfo,
    MountAccess,
};

//! Bounded compositor command channel with non-droppable emergency revocation delivery.
//!
//! Regular imperative commands (`FocusWindow`, `CloseWindow`, `Dpms`, `SetScale`, `SetMode`,
//! `SetBrightness`, `ClipboardClear`, `ClipboardSetText`, `SpawnTerminal`) reserve bounded queue
//! capacity *before* mutating compositor state so backpressure (`ErrorCode::RateLimited`) or a
//! closed consumer (`ErrorCode::Io`) never causes `CompState` to diverge from the Wayland/DRM
//! backend.
//!
//! [`CompositorCommand::EmergencyRevokeAll`] is carried over a dedicated coalescing
//! [`tokio::sync::watch`] signal checked ahead of regular commands in
//! [`CompositorCommandReceiver::try_recv`] and [`CompositorCommandReceiver::recv`], guaranteeing
//! fail-closed revocation is never dropped even when the regular queue is completely full.

use alan_ap::ErrorCode;
use tokio::sync::{mpsc, watch};

/// Typed imperative command emitted by [`crate::AlanCompBackend`] for real Wayland/DRM backends.
#[derive(Debug, Clone, PartialEq)]
pub enum CompositorCommand {
    /// Focus a mapped client window.
    FocusWindow { window_id: String },
    /// Request a client window to close.
    CloseWindow { window_id: String },
    /// Immediately cancel active automation leases and overlays.
    EmergencyRevokeAll,
    /// Toggle DPMS power state on one output or `"all"`.
    Dpms { output: String, on: bool },
    /// Update logical scale factor for an output.
    SetScale { output: String, scale: f32 },
    /// Switch output display mode (`auto` or `WxH[@Hz]`).
    SetMode {
        output: String,
        width: u32,
        height: u32,
        refresh_mhz: u32,
        mode: String,
    },
    /// Update backlight brightness percentage (`0..=100`).
    SetBrightness { output: String, percent: u8 },
    /// Clear the live Wayland clipboard selection.
    ClipboardClear,
    /// Update the live Wayland clipboard selection text.
    ClipboardSetText { text: String },
    /// Launch the configured standalone terminal argv (`Super+Return`).
    SpawnTerminal { argv: Vec<String> },
}

/// Internal sender pair coupling a bounded command queue with a non-droppable emergency channel.
pub(crate) struct CompositorCommandSender {
    tx: mpsc::Sender<CompositorCommand>,
    emergency_tx: watch::Sender<u64>,
}

impl CompositorCommandSender {
    /// Create a connected `(CompositorCommandSender, CompositorCommandReceiver)` pair.
    pub(crate) fn channel(capacity: usize) -> (Self, CompositorCommandReceiver) {
        let (tx, rx) = mpsc::channel(capacity.max(1));
        let (emergency_tx, emergency_rx) = watch::channel(0u64);
        (
            Self { tx, emergency_tx },
            CompositorCommandReceiver {
                rx,
                emergency_rx,
                seen_emergency_gen: 0,
                emergency_open: true,
            },
        )
    }

    /// Reserve one bounded regular-command slot fail-closed before mutating compositor state.
    pub(crate) fn try_reserve(&self) -> Result<mpsc::Permit<'_, CompositorCommand>, ErrorCode> {
        self.tx.try_reserve().map_err(|err| match err {
            mpsc::error::TrySendError::Full(()) => ErrorCode::RateLimited,
            mpsc::error::TrySendError::Closed(()) => ErrorCode::Io,
        })
    }

    /// Deliver a coalescing emergency revocation signal without competing for regular queue slots.
    ///
    /// Uses [`watch::Sender::send_modify`] so concurrent revocations increment the generation
    /// strictly monotonically under the watch channel lock. Returns `Err(ErrorCode::Io)` only if
    /// the [`CompositorCommandReceiver`] has been dropped.
    pub(crate) fn send_emergency_revoke(&self) -> Result<(), ErrorCode> {
        if self.emergency_tx.is_closed() {
            return Err(ErrorCode::Io);
        }
        self.emergency_tx.send_modify(|g| {
            *g = g.saturating_add(1);
        });
        if self.emergency_tx.is_closed() {
            return Err(ErrorCode::Io);
        }
        Ok(())
    }
}

/// Receiver for [`CompositorCommand`] prioritizing [`CompositorCommand::EmergencyRevokeAll`] over
/// queued regular commands.
pub struct CompositorCommandReceiver {
    rx: mpsc::Receiver<CompositorCommand>,
    emergency_rx: watch::Receiver<u64>,
    seen_emergency_gen: u64,
    emergency_open: bool,
}

impl CompositorCommandReceiver {
    fn take_pending_emergency(&mut self) -> Option<CompositorCommand> {
        let current = *self.emergency_rx.borrow_and_update();
        if current > self.seen_emergency_gen {
            self.seen_emergency_gen = current;
            Some(CompositorCommand::EmergencyRevokeAll)
        } else {
            None
        }
    }

    /// Non-blocking receive prioritizing any pending [`CompositorCommand::EmergencyRevokeAll`].
    pub fn try_recv(&mut self) -> Result<CompositorCommand, mpsc::error::TryRecvError> {
        if let Some(cmd) = self.take_pending_emergency() {
            return Ok(cmd);
        }
        self.rx.try_recv()
    }

    /// Await the next command, always prioritizing [`CompositorCommand::EmergencyRevokeAll`].
    pub async fn recv(&mut self) -> Option<CompositorCommand> {
        loop {
            if let Some(cmd) = self.take_pending_emergency() {
                return Some(cmd);
            }
            if !self.emergency_open {
                return self.rx.recv().await;
            }
            tokio::select! {
                biased;
                changed = self.emergency_rx.changed() => {
                    if changed.is_err() {
                        self.emergency_open = false;
                        // Loop once to check whether a final emergency gen arrived before drop,
                        // then drain any buffered regular commands from `self.rx`.
                    }
                }
                cmd = self.rx.recv() => {
                    return cmd;
                }
            }
        }
    }
}

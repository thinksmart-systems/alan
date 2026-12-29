//! Pure-Rust `systemd-logind` D-Bus adapter (`org.freedesktop.login1`) for immediate Linux
//! screen-lock, system-sleep, and session-resign revocation plus `IdleSinceHint` idle fallback.
//!
//! Pure mapping and idle-delta helpers compile cross-platform for unit testing; live `zbus`
//! D-Bus subscriptions compile strictly under `#[cfg(target_os = "linux")]`.

use super::super::{HidIdleSample, HidIdleSource, SystemRevocationEvent};

/// Map a `systemd-logind` signal or boolean property transition to a hard revocation trigger.
///
/// Returns `None` for non-revoking transitions (for example `PrepareForSleep(false)` on wake,
/// `LockedHint == false`, or `Active == true`).
pub(super) fn map_logind_signal(
    member: &str,
    active: Option<bool>,
) -> Option<SystemRevocationEvent> {
    match member {
        "Lock" => Some(SystemRevocationEvent::ScreenLocked),
        "PrepareForSleep" if active == Some(true) => Some(SystemRevocationEvent::SystemWillSleep),
        "LockedHint" if active == Some(true) => Some(SystemRevocationEvent::ScreenLocked),
        "Active" if active == Some(false) => Some(SystemRevocationEvent::SessionResigned),
        "SessionRemoved" => Some(SystemRevocationEvent::SessionResigned),
        _ => None,
    }
}

/// Convert `org.freedesktop.login1.Session` `IdleHint` + `IdleSinceHintMonotonic` (µs) into a
/// [`HidIdleSample`] tagged with [`HidIdleSource::LogindHint`].
///
/// Fails closed (returns `None`) whenever `idle_hint` is false or timestamps are invalid so
/// coarse `logind` hints never falsely reset the Companion idle countdown.
pub(super) fn compute_logind_idle_sample(
    idle_hint: bool,
    idle_since_monotonic_us: u64,
    now_monotonic_us: u64,
) -> Option<HidIdleSample> {
    if !idle_hint || idle_since_monotonic_us == 0 || now_monotonic_us < idle_since_monotonic_us {
        return None;
    }
    let elapsed_us = now_monotonic_us.saturating_sub(idle_since_monotonic_us);
    Some(HidIdleSample {
        idle_secs: (elapsed_us as f64) / 1_000_000.0,
        source: HidIdleSource::LogindHint,
    })
}

#[cfg(target_os = "linux")]
mod live {
    use std::future::poll_fn;
    use std::pin::Pin;
    use std::sync::{Arc, mpsc};
    use std::thread::JoinHandle;
    use std::time::Duration;

    use tokio::sync::oneshot;
    use zbus::export::futures_core::Stream;
    use zbus::{Connection, OwnedObjectPath, Proxy};

    use super::{compute_logind_idle_sample, map_logind_signal};
    use crate::companion::{HidIdleSample, SystemRevocationEvent};

    const LOGIND_DEST: &str = "org.freedesktop.login1";
    const LOGIND_MANAGER_PATH: &str = "/org/freedesktop/login1";
    const LOGIND_MANAGER_IFACE: &str = "org.freedesktop.login1.Manager";
    const LOGIND_SESSION_IFACE: &str = "org.freedesktop.login1.Session";

    async fn next_item<S: Stream>(mut stream: Pin<&mut S>) -> Option<S::Item> {
        poll_fn(|cx| stream.as_mut().poll_next(cx)).await
    }

    async fn resolve_session_path(conn: &Connection) -> Option<OwnedObjectPath> {
        let manager = Proxy::new(conn, LOGIND_DEST, LOGIND_MANAGER_PATH, LOGIND_MANAGER_IFACE)
            .await
            .ok()?;
        if let Ok(path) = manager
            .call::<_, _, OwnedObjectPath>("GetSessionByPID", &(std::process::id(),))
            .await
        {
            return Some(path);
        }
        if let Ok(session_id) = std::env::var("XDG_SESSION_ID")
            && !session_id.trim().is_empty()
            && let Ok(path) = manager
                .call::<_, _, OwnedObjectPath>("GetSession", &(session_id.trim(),))
                .await
        {
            return Some(path);
        }
        None
    }

    fn monotonic_now_us() -> Option<u64> {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: `ts` is a valid aligned `libc::timespec` pointer and `CLOCK_MONOTONIC` is a
        // read-only kernel clock query.
        let rc = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &raw mut ts) };
        if rc != 0 || ts.tv_sec < 0 || ts.tv_nsec < 0 {
            return None;
        }
        let secs = u64::try_from(ts.tv_sec).ok()?;
        let nsecs = u64::try_from(ts.tv_nsec).ok()?;
        secs.checked_mul(1_000_000)?.checked_add(nsecs / 1_000)
    }

    fn run_short_probe<T, F>(timeout: Duration, fut: F) -> Option<T>
    where
        F: std::future::Future<Output = Option<T>>,
    {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()?;
        rt.block_on(async { tokio::time::timeout(timeout, fut).await.ok().flatten() })
    }

    /// Check whether a live `systemd-logind` session is reachable on the system D-Bus.
    pub(crate) fn probe_logind_available() -> bool {
        run_short_probe(Duration::from_millis(250), async {
            let conn = Connection::system().await.ok()?;
            resolve_session_path(&conn).await.map(|_| true)
        })
        .unwrap_or(false)
    }

    /// Read coarse `systemd-logind` `IdleSinceHintMonotonic` fallback idle time.
    pub(crate) fn read_logind_idle_sample() -> Option<HidIdleSample> {
        let now_us = monotonic_now_us()?;
        run_short_probe(Duration::from_millis(200), async move {
            let conn = Connection::system().await.ok()?;
            let session_path = resolve_session_path(&conn).await?;
            let session = Proxy::new(&conn, LOGIND_DEST, session_path, LOGIND_SESSION_IFACE)
                .await
                .ok()?;
            let idle_hint: bool = session.get_property("IdleHint").await.ok()?;
            let idle_since_us: u64 = session.get_property("IdleSinceHintMonotonic").await.ok()?;
            compute_logind_idle_sample(idle_hint, idle_since_us, now_us)
        })
    }

    struct LogindRevocationGuard {
        stop_tx: Option<oneshot::Sender<()>>,
        thread: Option<JoinHandle<()>>,
    }

    impl Drop for LogindRevocationGuard {
        fn drop(&mut self) {
            if let Some(tx) = self.stop_tx.take() {
                let _ = tx.send(());
            }
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
        }
    }

    /// Install a `systemd-logind` D-Bus watcher that fires `on_event` on lock, sleep, or
    /// session resignation. Returns `None` fail-closed when the system bus or session is absent.
    pub(crate) fn install_logind_revocation_monitor(
        on_event: Arc<dyn Fn(SystemRevocationEvent) + Send + Sync>,
    ) -> Option<Box<dyn Send + Sync>> {
        let (ready_tx, ready_rx) = mpsc::sync_channel::<bool>(1);
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("alan-logind-revocation".into())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    let _ = ready_tx.send(false);
                    return;
                };
                rt.block_on(run_logind_watcher(on_event, ready_tx, stop_rx));
            })
            .ok()?;

        match ready_rx.recv_timeout(Duration::from_millis(500)) {
            Ok(true) => Some(Box::new(LogindRevocationGuard {
                stop_tx: Some(stop_tx),
                thread: Some(thread),
            })),
            _ => {
                let _ = stop_tx.send(());
                let _ = thread.join();
                None
            }
        }
    }

    async fn run_logind_watcher(
        on_event: Arc<dyn Fn(SystemRevocationEvent) + Send + Sync>,
        ready_tx: mpsc::SyncSender<bool>,
        mut stop_rx: oneshot::Receiver<()>,
    ) {
        let Ok(conn) = Connection::system().await else {
            let _ = ready_tx.send(false);
            return;
        };
        let Ok(manager) = Proxy::new(
            &conn,
            LOGIND_DEST,
            LOGIND_MANAGER_PATH,
            LOGIND_MANAGER_IFACE,
        )
        .await
        else {
            let _ = ready_tx.send(false);
            return;
        };
        let Ok(sleep_stream) = manager.receive_signal("PrepareForSleep").await else {
            let _ = ready_tx.send(false);
            return;
        };
        let Some(session_path) = resolve_session_path(&conn).await else {
            let _ = ready_tx.send(false);
            return;
        };
        let Ok(session) = Proxy::new(&conn, LOGIND_DEST, session_path, LOGIND_SESSION_IFACE).await
        else {
            let _ = ready_tx.send(false);
            return;
        };
        let Ok(lock_stream) = session.receive_signal("Lock").await else {
            let _ = ready_tx.send(false);
            return;
        };
        let locked_hint_stream = session.receive_property_changed::<bool>("LockedHint").await;
        let active_stream = session.receive_property_changed::<bool>("Active").await;
        tokio::pin!(sleep_stream, lock_stream, locked_hint_stream, active_stream);

        let _ = ready_tx.send(true);

        loop {
            tokio::select! {
                _ = &mut stop_rx => break,
                msg = next_item(sleep_stream.as_mut()) => {
                    let Some(msg) = msg else { break };
                    let active = msg.body().deserialize::<bool>().ok();
                    if let Some(ev) = map_logind_signal("PrepareForSleep", active) {
                        on_event(ev);
                    }
                }
                msg = next_item(lock_stream.as_mut()) => {
                    if msg.is_none() {
                        break;
                    }
                    if let Some(ev) = map_logind_signal("Lock", None) {
                        on_event(ev);
                    }
                }
                prop = next_item(locked_hint_stream.as_mut()) => {
                    let Some(prop) = prop else { break };
                    if let Ok(locked) = prop.get().await
                        && let Some(ev) = map_logind_signal("LockedHint", Some(locked))
                    {
                        on_event(ev);
                    }
                }
                prop = next_item(active_stream.as_mut()) => {
                    let Some(prop) = prop else { break };
                    if let Ok(active) = prop.get().await
                        && let Some(ev) = map_logind_signal("Active", Some(active))
                    {
                        on_event(ev);
                    }
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
pub(super) use live::{
    install_logind_revocation_monitor, probe_logind_available, read_logind_idle_sample,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_logind_lock_sleep_and_session_resign_signals_fail_closed() {
        assert_eq!(
            map_logind_signal("Lock", None),
            Some(SystemRevocationEvent::ScreenLocked)
        );
        assert_eq!(
            map_logind_signal("PrepareForSleep", Some(true)),
            Some(SystemRevocationEvent::SystemWillSleep)
        );
        assert_eq!(map_logind_signal("PrepareForSleep", Some(false)), None);
        assert_eq!(map_logind_signal("PrepareForSleep", None), None);
        assert_eq!(
            map_logind_signal("LockedHint", Some(true)),
            Some(SystemRevocationEvent::ScreenLocked)
        );
        assert_eq!(map_logind_signal("LockedHint", Some(false)), None);
        assert_eq!(
            map_logind_signal("Active", Some(false)),
            Some(SystemRevocationEvent::SessionResigned)
        );
        assert_eq!(map_logind_signal("Active", Some(true)), None);
        assert_eq!(
            map_logind_signal("SessionRemoved", None),
            Some(SystemRevocationEvent::SessionResigned)
        );
        assert_eq!(map_logind_signal("Unlock", None), None);
    }

    #[test]
    fn computes_logind_idle_sample_only_when_idle_hint_and_monotonic_delta_are_valid() {
        assert_eq!(
            compute_logind_idle_sample(false, 1_000_000, 5_000_000),
            None
        );
        assert_eq!(compute_logind_idle_sample(true, 0, 5_000_000), None);
        assert_eq!(compute_logind_idle_sample(true, 6_000_000, 5_000_000), None);
        let sample = compute_logind_idle_sample(true, 2_500_000, 7_000_000)
            .unwrap_or_else(|| unreachable!("valid idle delta"));
        assert_eq!(sample.source, HidIdleSource::LogindHint);
        assert!((sample.idle_secs - 4.5).abs() < 1e-6);
    }
}

//! Pure-Rust `systemd-logind` D-Bus adapter (`org.freedesktop.login1`) for immediate Linux
//! screen-lock, system-sleep, and session-resign revocation plus `IdleSinceHint` idle fallback.
//!
//! Pure mapping and idle-delta helpers compile cross-platform for unit testing; live `zbus`
//! D-Bus subscriptions compile strictly under `#[cfg(target_os = "linux")]`.

use std::sync::atomic::{AtomicBool, Ordering};

use super::super::{HidIdleSample, HidIdleSource, SystemRevocationEvent};

/// Handle termination of the `logind` watcher loop: always mark `armed = false`, and when the
/// watcher exited unexpectedly (e.g. system D-Bus disconnect rather than intentional teardown),
/// emit a fail-closed [`SystemRevocationEvent::MonitorLost`] revocation immediately.
pub(super) fn handle_watcher_exit(
    stopped_intentionally: bool,
    armed: &AtomicBool,
    on_event: &dyn Fn(SystemRevocationEvent),
) {
    armed.store(false, Ordering::Release);
    if !stopped_intentionally {
        on_event(SystemRevocationEvent::MonitorLost);
    }
}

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
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, mpsc};
    use std::thread::JoinHandle;
    use std::time::Duration;

    use tokio::sync::oneshot;
    use zbus::export::futures_core::Stream;
    use zbus::{Connection, OwnedObjectPath, Proxy};

    use super::super::LinuxRevocationGuard;
    use super::{compute_logind_idle_sample, handle_watcher_exit, map_logind_signal};
    use crate::companion::{HidIdleSample, SystemRevocationEvent};

    const LOGIND_DEST: &str = "org.freedesktop.login1";
    const LOGIND_MANAGER_PATH: &str = "/org/freedesktop/login1";
    const LOGIND_MANAGER_IFACE: &str = "org.freedesktop.login1.Manager";
    const LOGIND_SESSION_IFACE: &str = "org.freedesktop.login1.Session";
    const INIT_TIMEOUT: Duration = Duration::from_millis(500);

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

    /// Install a `systemd-logind` D-Bus watcher that fires `on_event` on lock, sleep, session
    /// resignation, or unexpected D-Bus disconnect. Initialization is strictly bounded and
    /// cancellable so GUI startup never stalls on a slow system bus.
    pub(crate) fn install_logind_revocation_monitor(
        on_event: Arc<dyn Fn(SystemRevocationEvent) + Send + Sync>,
    ) -> Option<LinuxRevocationGuard> {
        let (ready_tx, ready_rx) = mpsc::sync_channel::<bool>(1);
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let armed = Arc::new(AtomicBool::new(false));
        let armed_worker = Arc::clone(&armed);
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
                rt.block_on(run_logind_watcher(
                    on_event,
                    armed_worker,
                    ready_tx,
                    stop_rx,
                ));
            })
            .ok()?;

        match ready_rx.recv_timeout(INIT_TIMEOUT + Duration::from_millis(100)) {
            Ok(true) => Some(LinuxRevocationGuard::new(
                armed,
                Box::new(LogindRevocationGuard {
                    stop_tx: Some(stop_tx),
                    thread: Some(thread),
                }),
            )),
            _ => {
                let _ = stop_tx.send(());
                let _ = thread.join();
                None
            }
        }
    }

    async fn connect_logind_proxies() -> Option<(Connection, Proxy<'static>, Proxy<'static>)> {
        let conn = Connection::system().await.ok()?;
        let manager = Proxy::new_owned(
            conn.clone(),
            LOGIND_DEST,
            LOGIND_MANAGER_PATH,
            LOGIND_MANAGER_IFACE,
        )
        .await
        .ok()?;
        let session_path = resolve_session_path(&conn).await?;
        let session = Proxy::new_owned(
            conn.clone(),
            LOGIND_DEST,
            session_path,
            LOGIND_SESSION_IFACE,
        )
        .await
        .ok()?;
        Some((conn, manager, session))
    }

    async fn run_logind_watcher(
        on_event: Arc<dyn Fn(SystemRevocationEvent) + Send + Sync>,
        armed: Arc<AtomicBool>,
        ready_tx: mpsc::SyncSender<bool>,
        mut stop_rx: oneshot::Receiver<()>,
    ) {
        let setup = tokio::select! {
            _ = &mut stop_rx => {
                let _ = ready_tx.send(false);
                return;
            }
            res = tokio::time::timeout(INIT_TIMEOUT, async {
                let (conn, manager, session) = connect_logind_proxies().await?;
                let sleep_stream = manager.receive_signal("PrepareForSleep").await.ok()?;
                let lock_stream = session.receive_signal("Lock").await.ok()?;
                let locked_hint_stream = session.receive_property_changed::<bool>("LockedHint").await;
                let active_stream = session.receive_property_changed::<bool>("Active").await;
                Some((
                    conn,
                    manager,
                    session,
                    sleep_stream,
                    lock_stream,
                    locked_hint_stream,
                    active_stream,
                ))
            }) => res,
        };
        let Ok(Some((
            _conn,
            _manager,
            _session,
            sleep_stream,
            lock_stream,
            locked_hint_stream,
            active_stream,
        ))) = setup
        else {
            let _ = ready_tx.send(false);
            return;
        };
        tokio::pin!(sleep_stream, lock_stream, locked_hint_stream, active_stream);

        armed.store(true, Ordering::Release);
        let _ = ready_tx.send(true);

        let mut stopped_intentionally = false;
        loop {
            tokio::select! {
                _ = &mut stop_rx => {
                    stopped_intentionally = true;
                    break;
                }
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
        handle_watcher_exit(stopped_intentionally, &armed, &*on_event);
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

    #[test]
    fn unexpected_watcher_exit_disarms_guard_and_emits_fail_closed_revocation() {
        use std::sync::Mutex;

        let armed = AtomicBool::new(true);
        let events = Mutex::new(Vec::new());
        handle_watcher_exit(false, &armed, &|ev| {
            if let Ok(mut list) = events.lock() {
                list.push(ev);
            }
        });
        assert!(!armed.load(Ordering::Acquire));
        assert_eq!(
            events.lock().map(|g| g.clone()).unwrap_or_default(),
            vec![SystemRevocationEvent::MonitorLost]
        );

        // Intentional shutdown clears armed status without firing a spurious revocation.
        let armed2 = AtomicBool::new(true);
        let events2 = Mutex::new(Vec::new());
        handle_watcher_exit(true, &armed2, &|ev| {
            if let Ok(mut list) = events2.lock() {
                list.push(ev);
            }
        });
        assert!(!armed2.load(Ordering::Acquire));
        assert!(events2.lock().map(|g| g.is_empty()).unwrap_or(false));
    }
}

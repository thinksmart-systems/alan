//! Live Linux Wayland staging extension client (`ext-idle-notify-v1`,
//! `ext-foreign-toplevel-list-v1`, and on-demand MIME-filtered `ext-data-control-v1`).
//!
//! Runs on a dedicated background Wayland thread initialized with a strictly bounded,
//! cancellable two-roundtrip handshake so a stalled compositor never blocks GUI startup.

use std::collections::{HashMap, VecDeque};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use wayland_client::backend::ObjectId;
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_registry;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop, event_created_child,
};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_device_v1::{
    self, ExtDataControlDeviceV1,
};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_manager_v1::ExtDataControlManagerV1;
use wayland_protocols::ext::data_control::v1::client::ext_data_control_offer_v1::{
    self, ExtDataControlOfferV1,
};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_handle_v1::{
    self, ExtForeignToplevelHandleV1,
};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_list_v1::{
    self, ExtForeignToplevelListV1,
};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::{
    self, ExtIdleNotificationV1,
};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::ExtIdleNotifierV1;

use super::super::{HidIdleSample, PlatformAppSummary, SelectionPayload};
use super::layer_shell::{WakeSender, drain_wake_fd};
use super::wayland::{
    IDLE_NOTIFY_TIMEOUT_MS, MAX_CLIPBOARD_BYTES, OfferMimeCollector, SelectionReadAction,
    WaylandIdleState, decode_clipboard_bytes, normalize_toplevel_apps, plan_selection_read,
};

const WAYLAND_INIT_TIMEOUT: Duration = Duration::from_millis(300);
const SELECTION_CMD_TIMEOUT: Duration = Duration::from_millis(60);
const SELECTION_PIPE_TIMEOUT: Duration = Duration::from_millis(60);
const INIT_SYNC_GLOBALS: u64 = 1;
const INIT_SYNC_SUBSCRIPTIONS: u64 = 2;
const MAX_PENDING_OFFERS: usize = 32;
const MAX_TOPLEVELS: usize = 512;

enum OfferPipe {
    Absent,
    Pipe(OwnedFd),
    Failed,
}

struct SelectionPipes {
    serial: isize,
    clipboard: OfferPipe,
    primary: OfferPipe,
}

enum SessionCmd {
    ReadSelection {
        reply_tx: mpsc::SyncSender<SelectionPipes>,
    },
    Shutdown,
}

#[derive(Default)]
struct WaylandSnapshot {
    connected: bool,
    has_idle_notify: bool,
    has_toplevel_list: bool,
    has_data_control: bool,
    idle_state: WaylandIdleState,
    apps: Vec<PlatformAppSummary>,
    selection_serial: isize,
    has_readable_selection: bool,
    has_readable_primary: bool,
}

impl WaylandSnapshot {
    fn mark_disconnected(&mut self) {
        self.connected = false;
        self.has_idle_notify = false;
        self.has_toplevel_list = false;
        self.has_data_control = false;
        self.idle_state.on_disconnected();
        self.apps.clear();
        self.has_readable_selection = false;
        self.has_readable_primary = false;
    }
}

struct OfferEntry {
    offer: ExtDataControlOfferV1,
    collector: OfferMimeCollector,
}

struct ToplevelEntry {
    handle: ExtForeignToplevelHandleV1,
    pending_app_id: String,
    committed_app_id: String,
}

struct SessionState {
    shared: Arc<Mutex<WaylandSnapshot>>,
    seat: Option<WlSeat>,
    idle_notifier: Option<ExtIdleNotifierV1>,
    idle_notification: Option<ExtIdleNotificationV1>,
    toplevel_list: Option<ExtForeignToplevelListV1>,
    toplevels: HashMap<ObjectId, ToplevelEntry>,
    data_manager: Option<ExtDataControlManagerV1>,
    data_device: Option<ExtDataControlDeviceV1>,
    pending_offers: HashMap<ObjectId, OfferEntry>,
    pending_offer_order: VecDeque<ObjectId>,
    active_selection: Option<(ExtDataControlOfferV1, String)>,
    active_primary: Option<(ExtDataControlOfferV1, String)>,
    globals_synced: bool,
    subscriptions_synced: bool,
}

impl SessionState {
    fn new(shared: Arc<Mutex<WaylandSnapshot>>) -> Self {
        Self {
            shared,
            seat: None,
            idle_notifier: None,
            idle_notification: None,
            toplevel_list: None,
            toplevels: HashMap::new(),
            data_manager: None,
            data_device: None,
            pending_offers: HashMap::new(),
            pending_offer_order: VecDeque::new(),
            active_selection: None,
            active_primary: None,
            globals_synced: false,
            subscriptions_synced: false,
        }
    }

    fn start_subscriptions(&mut self, qh: &QueueHandle<Self>) -> bool {
        let mut has_idle = false;
        let mut has_data = false;
        let has_toplevel = self.toplevel_list.is_some();

        if let (Some(notifier), Some(seat)) = (&self.idle_notifier, &self.seat) {
            let ignores_inhibitors = notifier.version() >= 2;
            let notification = if ignores_inhibitors {
                notifier.get_input_idle_notification(IDLE_NOTIFY_TIMEOUT_MS, seat, qh, ())
            } else {
                notifier.get_idle_notification(IDLE_NOTIFY_TIMEOUT_MS, seat, qh, ())
            };
            self.idle_notification = Some(notification);
            has_idle = true;
            if let Ok(mut snap) = self.shared.lock() {
                snap.idle_state = WaylandIdleState::on_subscribed(ignores_inhibitors);
            }
        }

        if let (Some(manager), Some(seat)) = (&self.data_manager, &self.seat) {
            self.data_device = Some(manager.get_data_device(seat, qh, ()));
            has_data = true;
        }

        if let Ok(mut snap) = self.shared.lock() {
            snap.connected = has_idle || has_toplevel || has_data;
            snap.has_idle_notify = has_idle;
            snap.has_toplevel_list = has_toplevel;
            snap.has_data_control = has_data;
        }
        has_idle || has_toplevel || has_data
    }

    fn has_any_live_extension(&self) -> bool {
        self.shared
            .lock()
            .map(|s| s.has_idle_notify || s.has_toplevel_list || s.has_data_control)
            .unwrap_or(false)
    }

    fn refresh_apps(&self) {
        let apps = normalize_toplevel_apps(
            self.toplevels
                .values()
                .map(|entry| entry.committed_app_id.as_str()),
        );
        if let Ok(mut snap) = self.shared.lock() {
            snap.apps = apps;
        }
    }

    fn apply_selection_event(&mut self, incoming: Option<ExtDataControlOfferV1>, primary: bool) {
        let next = match incoming {
            Some(offer) => {
                let oid = offer.id();
                self.pending_offer_order.retain(|id| id != &oid);
                let selected_mime = self
                    .pending_offers
                    .remove(&oid)
                    .and_then(|entry| entry.collector.into_selected_mime());
                match selected_mime {
                    Some(mime) => Some((offer, mime)),
                    None => {
                        offer.destroy();
                        None
                    }
                }
            }
            None => None,
        };

        let slot = if primary {
            &mut self.active_primary
        } else {
            &mut self.active_selection
        };
        if let Some((old_offer, _)) = slot.take()
            && next.as_ref().is_none_or(|(n, _)| n.id() != old_offer.id())
        {
            old_offer.destroy();
        }
        *slot = next;

        let has_sel = self.active_selection.is_some();
        let has_prim = self.active_primary.is_some();
        if let Ok(mut snap) = self.shared.lock() {
            snap.has_readable_selection = has_sel;
            snap.has_readable_primary = has_prim;
            snap.selection_serial = next_nonzero_serial(snap.selection_serial);
        }
    }

    fn clear_data_control(&mut self) {
        if let Some((offer, _)) = self.active_selection.take() {
            offer.destroy();
        }
        if let Some((offer, _)) = self.active_primary.take() {
            offer.destroy();
        }
        for (_, entry) in self.pending_offers.drain() {
            entry.offer.destroy();
        }
        self.pending_offer_order.clear();
        if let Some(device) = self.data_device.take() {
            device.destroy();
        }
        if let Ok(mut snap) = self.shared.lock() {
            let had_access = snap.has_data_control || snap.selection_serial != 0;
            snap.has_data_control = false;
            snap.has_readable_selection = false;
            snap.has_readable_primary = false;
            if had_access {
                snap.selection_serial = next_nonzero_serial(snap.selection_serial);
            }
        }
    }

    fn teardown(&mut self) {
        self.clear_data_control();
        for (_, entry) in self.toplevels.drain() {
            entry.handle.destroy();
        }
        if let Some(list) = self.toplevel_list.take() {
            list.stop();
            list.destroy();
        }
        if let Some(notif) = self.idle_notification.take() {
            notif.destroy();
        }
        if let Some(notifier) = self.idle_notifier.take() {
            notifier.destroy();
        }
        if let Some(manager) = self.data_manager.take() {
            manager.destroy();
        }
        if let Ok(mut snap) = self.shared.lock() {
            snap.mark_disconnected();
        }
    }
}

fn next_nonzero_serial(prev: isize) -> isize {
    let next = prev.wrapping_add(1);
    if next == 0 { 1 } else { next }
}

fn create_clipboard_pipe() -> std::io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [-1i32; 2];
    // SAFETY: `fds` is a valid 2-element `i32` array; `pipe2` initializes both descriptors
    // with `O_CLOEXEC` on success (`rc == 0`). Keep the write end blocking so clipboard owners
    // writing > pipe-buffer payloads never hit spurious `EAGAIN`, and set `O_NONBLOCK` only
    // on our read end below.
    let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: Both descriptors were freshly created by `pipe2` above and are uniquely owned.
    let (read_fd, write_fd) =
        unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    // SAFETY: `read_fd` is a valid open descriptor owned by this function.
    let flags = unsafe { libc::fcntl(read_fd.as_raw_fd(), libc::F_GETFL) };
    if flags < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `read_fd` is a valid open descriptor and `flags | O_NONBLOCK` preserves existing flags.
    if unsafe { libc::fcntl(read_fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok((read_fd, write_fd))
}

fn request_offer_pipe(slot: Option<&(ExtDataControlOfferV1, String)>) -> OfferPipe {
    let Some((offer, mime)) = slot else {
        return OfferPipe::Absent;
    };
    let Ok((read_fd, write_fd)) = create_clipboard_pipe() else {
        return OfferPipe::Failed;
    };
    offer.receive(mime.clone(), write_fd.as_fd());
    drop(write_fd);
    OfferPipe::Pipe(read_fd)
}

fn read_offer_pipe(pipe: OfferPipe) -> Result<Option<String>, ()> {
    match pipe {
        OfferPipe::Absent => Ok(None),
        OfferPipe::Failed => Err(()),
        OfferPipe::Pipe(fd) => read_fd_bounded(fd, MAX_CLIPBOARD_BYTES, SELECTION_PIPE_TIMEOUT)
            .map(|bytes| decode_clipboard_bytes(&bytes)),
    }
}

fn read_fd_bounded(fd: OwnedFd, max_bytes: usize, timeout: Duration) -> Result<Vec<u8>, ()> {
    let deadline = Instant::now() + timeout;
    let limit = max_bytes.saturating_add(1);
    let mut out = Vec::new();
    let mut chunk = [0u8; 4096];

    loop {
        if out.len() >= limit {
            return Ok(out);
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Err(());
        };
        let timeout_ms =
            i32::try_from(remaining.as_millis().clamp(1, i32::MAX as u128)).unwrap_or(1);
        let mut pfd = libc::pollfd {
            fd: fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` is a valid single-element `libc::pollfd` with an open owned fd.
        let ready = unsafe { libc::poll(&raw mut pfd, 1, timeout_ms) };
        if ready < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(());
        }
        if ready == 0 {
            return Err(());
        }
        loop {
            let want = (limit - out.len()).min(chunk.len());
            if want == 0 {
                return Ok(out);
            }
            // SAFETY: `fd` is open and non-blocking; `chunk[..want]` is valid writable memory.
            let n = unsafe { libc::read(fd.as_raw_fd(), chunk.as_mut_ptr().cast(), want) };
            if n == 0 {
                return Ok(out);
            }
            if let Ok(count) = usize::try_from(n) {
                out.extend_from_slice(&chunk[..count]);
                continue;
            }
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::WouldBlock {
                break;
            }
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(());
        }
    }
}

enum PollOutcome {
    Ready { wayland: bool, wake: bool },
    TimedOut,
    Interrupted,
    Error,
}

fn poll_wayland_or_wake(wayland_fd: i32, wake_fd: i32, timeout_ms: i32) -> PollOutcome {
    let mut pollfds = [
        libc::pollfd {
            fd: wayland_fd,
            events: libc::POLLIN,
            revents: 0,
        },
        libc::pollfd {
            fd: wake_fd,
            events: libc::POLLIN,
            revents: 0,
        },
    ];
    // SAFETY: `pollfds` points to 2 initialized `libc::pollfd` entries with valid fds.
    let ready = unsafe { libc::poll(pollfds.as_mut_ptr(), 2, timeout_ms) };
    if ready < 0 {
        return if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
            PollOutcome::Interrupted
        } else {
            PollOutcome::Error
        };
    }
    if ready == 0 {
        return PollOutcome::TimedOut;
    }
    PollOutcome::Ready {
        wayland: (pollfds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0,
        wake: (pollfds[1].revents & libc::POLLIN) != 0,
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for SessionState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_seat" if state.seat.is_none() => {
                    state.seat = Some(registry.bind::<WlSeat, _, _>(name, version.min(9), qh, ()));
                }
                "ext_idle_notifier_v1" if state.idle_notifier.is_none() => {
                    state.idle_notifier = Some(registry.bind::<ExtIdleNotifierV1, _, _>(
                        name,
                        version.min(2),
                        qh,
                        (),
                    ));
                }
                "ext_foreign_toplevel_list_v1" if state.toplevel_list.is_none() => {
                    state.toplevel_list =
                        Some(registry.bind::<ExtForeignToplevelListV1, _, _>(name, 1, qh, ()));
                }
                "ext_data_control_manager_v1" if state.data_manager.is_none() => {
                    state.data_manager =
                        Some(registry.bind::<ExtDataControlManagerV1, _, _>(name, 1, qh, ()));
                }
                _ => {}
            }
        }
    }
}

delegate_noop!(SessionState: ignore WlSeat);
delegate_noop!(SessionState: ignore ExtIdleNotifierV1);
delegate_noop!(SessionState: ignore ExtDataControlManagerV1);

impl Dispatch<WlCallback, u64> for SessionState {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        seq: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if !matches!(event, wl_callback::Event::Done { .. }) {
            return;
        }
        if *seq == INIT_SYNC_GLOBALS {
            state.globals_synced = true;
        } else if *seq == INIT_SYNC_SUBSCRIPTIONS {
            state.subscriptions_synced = true;
        }
    }
}

impl Dispatch<ExtIdleNotificationV1, ()> for SessionState {
    fn event(
        state: &mut Self,
        _: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let now = Instant::now();
        if let Ok(mut snap) = state.shared.lock() {
            match event {
                ext_idle_notification_v1::Event::Idled => snap.idle_state.on_idled(now),
                ext_idle_notification_v1::Event::Resumed => snap.idle_state.on_resumed(now),
                _ => {}
            }
        }
    }
}

impl Dispatch<ExtForeignToplevelListV1, ()> for SessionState {
    fn event(
        state: &mut Self,
        _: &ExtForeignToplevelListV1,
        event: ext_foreign_toplevel_list_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_foreign_toplevel_list_v1::Event::Toplevel { toplevel } => {
                if state.toplevels.len() < MAX_TOPLEVELS {
                    let key = toplevel.id();
                    state.toplevels.insert(
                        key,
                        ToplevelEntry {
                            handle: toplevel,
                            pending_app_id: String::new(),
                            committed_app_id: String::new(),
                        },
                    );
                } else {
                    toplevel.destroy();
                }
            }
            ext_foreign_toplevel_list_v1::Event::Finished => {
                for (_, entry) in state.toplevels.drain() {
                    entry.handle.destroy();
                }
                if let Some(list) = state.toplevel_list.take() {
                    list.destroy();
                }
                if let Ok(mut snap) = state.shared.lock() {
                    snap.has_toplevel_list = false;
                    snap.apps.clear();
                }
            }
            _ => {}
        }
    }

    event_created_child!(SessionState, ExtForeignToplevelListV1, [
        ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for SessionState {
    fn event(
        state: &mut Self,
        handle: &ExtForeignToplevelHandleV1,
        event: ext_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                if let Some(entry) = state.toplevels.get_mut(&handle.id()) {
                    entry.pending_app_id = app_id;
                }
            }
            ext_foreign_toplevel_handle_v1::Event::Done => {
                if let Some(entry) = state.toplevels.get_mut(&handle.id()) {
                    entry.committed_app_id.clone_from(&entry.pending_app_id);
                }
                state.refresh_apps();
            }
            ext_foreign_toplevel_handle_v1::Event::Closed => {
                if let Some(entry) = state.toplevels.remove(&handle.id()) {
                    entry.handle.destroy();
                } else {
                    handle.destroy();
                }
                state.refresh_apps();
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtDataControlDeviceV1, ()> for SessionState {
    fn event(
        state: &mut Self,
        _: &ExtDataControlDeviceV1,
        event: ext_data_control_device_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_device_v1::Event::DataOffer { id } => {
                let key = id.id();
                while state.pending_offers.len() >= MAX_PENDING_OFFERS {
                    let Some(oldest) = state.pending_offer_order.pop_front() else {
                        break;
                    };
                    if let Some(entry) = state.pending_offers.remove(&oldest) {
                        entry.offer.destroy();
                    }
                }
                state.pending_offer_order.push_back(key.clone());
                state.pending_offers.insert(
                    key,
                    OfferEntry {
                        offer: id,
                        collector: OfferMimeCollector::default(),
                    },
                );
            }
            ext_data_control_device_v1::Event::Selection { id } => {
                state.apply_selection_event(id, false);
            }
            ext_data_control_device_v1::Event::PrimarySelection { id } => {
                state.apply_selection_event(id, true);
            }
            ext_data_control_device_v1::Event::Finished => {
                state.clear_data_control();
            }
            _ => {}
        }
    }

    event_created_child!(SessionState, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ExtDataControlOfferV1, ()> for SessionState {
    fn event(
        state: &mut Self,
        offer: &ExtDataControlOfferV1,
        event: ext_data_control_offer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_data_control_offer_v1::Event::Offer { mime_type } = event
            && let Some(entry) = state.pending_offers.get_mut(&offer.id())
        {
            entry.collector.observe(&mime_type);
        }
    }
}

fn poll_until_done(
    conn: &Connection,
    event_queue: &mut EventQueue<SessionState>,
    state: &mut SessionState,
    wake_read_fd: &OwnedFd,
    deadline: Instant,
    is_done: impl Fn(&SessionState) -> bool,
) -> bool {
    if conn.flush().is_err() {
        return false;
    }
    loop {
        if event_queue.dispatch_pending(state).is_err() {
            return false;
        }
        if is_done(state) {
            return true;
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        let timeout_ms =
            i32::try_from(remaining.as_millis().clamp(1, i32::MAX as u128)).unwrap_or(1);
        let Some(guard) = event_queue.prepare_read() else {
            continue;
        };
        match poll_wayland_or_wake(
            guard.connection_fd().as_raw_fd(),
            wake_read_fd.as_raw_fd(),
            timeout_ms,
        ) {
            PollOutcome::Interrupted => {
                drop(guard);
            }
            PollOutcome::TimedOut | PollOutcome::Error => {
                drop(guard);
                return false;
            }
            PollOutcome::Ready { wake: true, .. } => {
                drop(guard);
                return false;
            }
            PollOutcome::Ready { wayland: true, .. } => {
                if guard.read().is_err() {
                    return false;
                }
            }
            PollOutcome::Ready {
                wayland: false,
                wake: false,
            } => {
                drop(guard);
            }
        }
    }
}

fn bounded_session_init(
    conn: &Connection,
    event_queue: &mut EventQueue<SessionState>,
    state: &mut SessionState,
    wake_read_fd: &OwnedFd,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    let qh = event_queue.handle();
    let display = conn.display();
    let _registry = display.get_registry(&qh, ());
    let _sync1 = display.sync(&qh, INIT_SYNC_GLOBALS);
    if !poll_until_done(conn, event_queue, state, wake_read_fd, deadline, |s| {
        s.globals_synced
    }) {
        return false;
    }
    if !state.start_subscriptions(&qh) {
        return false;
    }
    let _sync2 = display.sync(&qh, INIT_SYNC_SUBSCRIPTIONS);
    if !poll_until_done(conn, event_queue, state, wake_read_fd, deadline, |s| {
        s.subscriptions_synced
    }) {
        return false;
    }
    state.has_any_live_extension()
}

fn run_session_loop(
    conn: Connection,
    mut event_queue: EventQueue<SessionState>,
    mut state: SessionState,
    rx: mpsc::Receiver<SessionCmd>,
    wake_read_fd: OwnedFd,
) {
    loop {
        let mut shutdown = false;
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                SessionCmd::ReadSelection { reply_tx } => {
                    let serial = state.shared.lock().map(|s| s.selection_serial).unwrap_or(0);
                    let clipboard = request_offer_pipe(state.active_selection.as_ref());
                    let primary = request_offer_pipe(state.active_primary.as_ref());
                    let _ = conn.flush();
                    let _ = reply_tx.send(SelectionPipes {
                        serial,
                        clipboard,
                        primary,
                    });
                }
                SessionCmd::Shutdown => {
                    shutdown = true;
                    break;
                }
            }
        }
        let _ = conn.flush();
        if shutdown || event_queue.dispatch_pending(&mut state).is_err() {
            break;
        }
        let Some(guard) = event_queue.prepare_read() else {
            continue;
        };
        match poll_wayland_or_wake(
            guard.connection_fd().as_raw_fd(),
            wake_read_fd.as_raw_fd(),
            -1,
        ) {
            PollOutcome::Interrupted => {
                drop(guard);
            }
            PollOutcome::TimedOut | PollOutcome::Error => {
                drop(guard);
                break;
            }
            PollOutcome::Ready { wayland, wake } => {
                if wake {
                    drain_wake_fd(&wake_read_fd);
                }
                if wayland {
                    if guard.read().is_err() || event_queue.dispatch_pending(&mut state).is_err() {
                        break;
                    }
                } else {
                    drop(guard);
                }
            }
        }
    }
    state.teardown();
    let _ = conn.flush();
}

/// Background Wayland session client holding live `ext-idle-notify-v1`,
/// `ext-foreign-toplevel-list-v1`, and `ext-data-control-v1` subscriptions.
pub(super) struct WaylandSessionClient {
    shared: Arc<Mutex<WaylandSnapshot>>,
    tx: Mutex<mpsc::Sender<SessionCmd>>,
    wake: WakeSender,
    thread: Option<JoinHandle<()>>,
}

impl WaylandSessionClient {
    pub(super) fn try_connect() -> Option<Self> {
        let (wake, wake_read_fd) = WakeSender::new_pair().ok()?;
        let (tx, rx) = mpsc::channel::<SessionCmd>();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<bool>(1);
        let shared = Arc::new(Mutex::new(WaylandSnapshot::default()));
        let shared_worker = Arc::clone(&shared);

        let thread = std::thread::Builder::new()
            .name("alan-wayland-session".into())
            .spawn(move || {
                let Ok(conn) = Connection::connect_to_env() else {
                    let _ = ready_tx.send(false);
                    return;
                };
                let mut event_queue = conn.new_event_queue::<SessionState>();
                let mut state = SessionState::new(shared_worker);
                if !bounded_session_init(
                    &conn,
                    &mut event_queue,
                    &mut state,
                    &wake_read_fd,
                    WAYLAND_INIT_TIMEOUT,
                ) {
                    state.teardown();
                    let _ = ready_tx.send(false);
                    return;
                }
                let _ = ready_tx.send(true);
                run_session_loop(conn, event_queue, state, rx, wake_read_fd);
            })
            .ok()?;

        match ready_rx.recv_timeout(WAYLAND_INIT_TIMEOUT + Duration::from_millis(100)) {
            Ok(true) => Some(Self {
                shared,
                tx: Mutex::new(tx),
                wake,
                thread: Some(thread),
            }),
            _ => {
                let _ = tx.send(SessionCmd::Shutdown);
                wake.wake();
                let _ = thread.join();
                None
            }
        }
    }

    pub(super) fn has_data_control(&self) -> bool {
        self.shared
            .lock()
            .map(|s| s.connected && s.has_data_control)
            .unwrap_or(false)
    }

    pub(super) fn idle_sample(&self) -> Option<HidIdleSample> {
        let now = Instant::now();
        self.shared
            .lock()
            .ok()
            .filter(|s| s.connected && s.has_idle_notify)
            .and_then(|s| s.idle_state.sample(now))
    }

    pub(super) fn running_apps(&self) -> Vec<PlatformAppSummary> {
        self.shared
            .lock()
            .ok()
            .filter(|s| s.connected && s.has_toplevel_list)
            .map(|s| s.apps.clone())
            .unwrap_or_default()
    }

    pub(super) fn read_selection_snapshot(
        &self,
        last_serial: &mut Option<isize>,
    ) -> Option<SelectionPayload> {
        let action = {
            let snap = self.shared.lock().ok()?;
            plan_selection_read(
                snap.connected,
                snap.has_data_control,
                snap.selection_serial,
                snap.has_readable_selection,
                snap.has_readable_primary,
                *last_serial,
            )
        };
        let serial = match action {
            SelectionReadAction::Skip => return None,
            SelectionReadAction::Clear { serial } => {
                *last_serial = Some(serial);
                return Some(SelectionPayload::default());
            }
            SelectionReadAction::ReadPipes { serial } => serial,
        };
        let (reply_tx, reply_rx) = mpsc::sync_channel::<SelectionPipes>(1);
        {
            let tx = self.tx.lock().ok()?;
            if tx.send(SessionCmd::ReadSelection { reply_tx }).is_err() {
                return None;
            }
        }
        self.wake.wake();
        let pipes = reply_rx.recv_timeout(SELECTION_CMD_TIMEOUT).ok()?;
        let Ok(clipboard_text) = read_offer_pipe(pipes.clipboard) else {
            return None;
        };
        let Ok(active_selection) = read_offer_pipe(pipes.primary) else {
            return None;
        };
        let ack_serial = if pipes.serial != 0 {
            pipes.serial
        } else {
            serial
        };
        *last_serial = Some(ack_serial);
        Some(SelectionPayload {
            clipboard_text,
            active_selection,
            source_app: None,
            source_window_title: None,
        })
    }
}

impl Drop for WaylandSessionClient {
    fn drop(&mut self) {
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.send(SessionCmd::Shutdown);
        }
        self.wake.wake();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

//! One independently polled controller per paired peer. The spare controller
//! handles QR/manual pairing without interrupting any mounted workstation.
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::{
    controller::{AlanIosController, UiAction},
    platform_ios::{AppLifecycleEvent, PlatformIos, parse_apns_user_info, write_private_json},
    remote_client::{PairedHost, RemoteNamespaceConnector, TransportState},
    spawn_controller_bridge,
    views::{ActionCallback, MobileUiState},
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::{self, WeakUnboundedSender};

mod dashboard;
pub(crate) use dashboard::{MachineRow, MachineStatus, row_title, rows};

#[derive(Serialize, Deserialize)]
struct Saved {
    // Keep the selected record readable by 0.2.11. Old files need no rewrite.
    #[serde(flatten)]
    selected: PairedHost,
    #[serde(default)]
    others: Vec<PairedHost>,
}

fn restore(path: &Path) -> Result<Vec<PairedHost>> {
    let bytes = match std::fs::read(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        other => other?,
    };
    let Saved { selected, others } = serde_json::from_slice(&bytes)?;
    let mut hosts = vec![selected];
    for host in others {
        ensure!(
            !hosts.iter().any(|h| h.peer_id == host.peer_id),
            "duplicate identity"
        );
        hosts.push(host);
    }
    for host in &hosts {
        host.to_endpoint_addr()?;
    }
    Ok(hosts)
}

enum Event {
    State(u64, Box<MobileUiState>),
    Action(Option<u64>, UiAction),
}
pub(crate) type Dispatch = Arc<dyn Fn(Option<u64>, UiAction) + Send + Sync>;
pub(crate) fn scoped(send: &Dispatch, selection: u64) -> ActionCallback {
    let send = send.clone();
    Arc::new(move |action| send(Some(selection), action))
}

struct Worker {
    id: u64,
    state: MobileUiState,
    send: ActionCallback,
}

struct Factory {
    platform: Arc<dyn PlatformIos>,
    connector: Arc<dyn RemoteNamespaceConnector>,
    tx: WeakUnboundedSender<Event>,
    next: u64,
}
impl Factory {
    fn start(&mut self, host: Option<PairedHost>) -> Worker {
        self.next += 1;
        let id = self.next;
        let mut controller = AlanIosController::new(
            self.platform.clone(),
            self.connector.clone(),
            "Alan iOS",
            None,
        );
        if let Some(host) = host {
            controller.set_paired_host(host);
        }
        let state = controller.ui_state();
        let tx = self.tx.clone();
        let send = spawn_controller_bridge(
            controller,
            Arc::new(move |s| {
                if let Some(tx) = tx.upgrade() {
                    let _ = tx.send(Event::State(id, Box::new(s)));
                }
            }),
        );
        if state.paired.is_some() {
            send(UiAction::Refresh);
        }
        Worker { id, state, send }
    }
}

struct Machines {
    path: PathBuf,
    factory: Factory,
    spare: Worker,
    // Selected first, other machines keep polling under their own leases.
    live: Vec<Worker>,
    selection: u64,
    error: Option<String>,
    unreadable: bool,
    background: bool,
}

impl Machines {
    fn save(&self, selected: Option<&PairedHost>, forget_current: bool) -> Result<()> {
        ensure!(!self.unreadable, "unreadable machine list");
        if let Some(selected) = selected {
            selected.to_endpoint_addr()?;
            let others = self
                .live
                .iter()
                .skip(usize::from(forget_current))
                .filter_map(|w| w.state.paired.as_ref())
                .filter(|h| h.peer_id != selected.peer_id)
                .cloned()
                .collect();
            write_private_json(
                &self.path,
                &Saved {
                    selected: selected.clone(),
                    others,
                },
            )
        } else {
            ensure!(
                forget_current && self.live.len() == 1,
                "no selected machine"
            );
            std::fs::remove_file(&self.path)?;
            Ok(())
        }
    }

    fn change_selection(&mut self) {
        self.selection += 1;
        self.error = None;
        if let Some(active) = self.live.first_mut() {
            active.state.route = Default::default();
            (active.send)(UiAction::NavigateHome);
        }
    }

    fn forget(&mut self) -> Result<()> {
        if self.live.is_empty() {
            return Ok(());
        }
        self.save(self.live.get(1).and_then(|w| w.state.paired.as_ref()), true)?;
        (self.live.remove(0).send)(UiAction::DisconnectHost);
        self.reset_spare();
        self.change_selection();
        Ok(())
    }

    fn reset_spare(&mut self) {
        (self.spare.send)(UiAction::DisconnectHost);
        self.spare = self.factory.start(None);
    }

    fn select(&mut self, peer: &str) -> Result<bool> {
        let Some(pos) = self
            .live
            .iter()
            .position(|w| w.state.paired.as_ref().is_some_and(|h| h.peer_id == peer))
        else {
            return Ok(false);
        };
        if pos != 0 {
            self.save(self.live[pos].state.paired.as_ref(), false)?;
            self.live[..=pos].rotate_right(1);
            self.reset_spare();
            self.change_selection();
        }
        Ok(true)
    }

    fn update(&mut self, id: u64, state: MobileUiState) -> Result<()> {
        if id != self.spare.id {
            if let Some(w) = self.live.iter_mut().find(|w| w.id == id) {
                w.state = state;
            }
            return Ok(());
        }
        self.spare.state = state;
        if let Some(host) = self.spare.state.paired.clone() {
            if let Err(e) = self.save(Some(&host), false) {
                self.reset_spare();
                return Err(e);
            }
            if let Some(pos) = self.live.iter().position(|w| {
                w.state
                    .paired
                    .as_ref()
                    .is_some_and(|h| h.peer_id == host.peer_id)
            }) {
                (self.live.remove(pos).send)(UiAction::DisconnectHost);
            }
            let paired = std::mem::replace(&mut self.spare, self.factory.start(None));
            self.live.insert(0, paired);
            self.change_selection();
        }
        Ok(())
    }

    fn action(&mut self, scope: Option<u64>, action: UiAction) -> Result<()> {
        if scope.is_some_and(|s| s != self.selection) {
            return Ok(());
        }
        match action {
            UiAction::NetworkChanged | UiAction::Lifecycle(_) => {
                if let UiAction::Lifecycle(event) = &action {
                    self.background = matches!(
                        event,
                        AppLifecycleEvent::DidEnterBackground | AppLifecycleEvent::WillResignActive
                    );
                    if self.background {
                        self.reset_spare();
                    }
                }
                for w in &self.live {
                    (w.send)(action.clone());
                }
            }
            UiAction::WakeNotification(ref raw) => {
                if let Ok(link) = parse_apns_user_info(raw)
                    && self.select(&link.peer_id)?
                {
                    (self.live[0].send)(action);
                }
            }
            UiAction::SelectMachine(peer) => {
                self.select(&peer)?;
            }
            UiAction::DisconnectHost => self.forget()?,
            UiAction::PairWithToken(_)
            | UiAction::PairViaQr
            | UiAction::QrScanCompleted(_)
            | UiAction::UpdatePairingTokenDraft(_) => {
                if !self.background && !self.unreadable {
                    self.error = None;
                    (self.spare.send)(action);
                }
            }
            UiAction::CheckForUpdate
            | UiAction::UpdateCheckCompleted(_)
            | UiAction::InstallUpdate => (self.live.first().unwrap_or(&self.spare).send)(action),
            _ => {
                if let Some(active) = self.live.first() {
                    self.error = None;
                    (active.send)(action)
                }
            }
        }
        Ok(())
    }

    fn project(&self) -> MobileUiState {
        let pairing = &self.spare.state;
        let mut s = self.live.first().map_or(pairing, |w| &w.state).clone();
        s.selection = self.selection;
        s.pairing_token_draft
            .clone_from(&pairing.pairing_token_draft);
        s.pairing_in_progress = pairing.transport_state == TransportState::Connecting;
        if !s.pairing_in_progress {
            s.pairing_status.clone_from(&pairing.status_banner);
        }
        if let Some(error) = &self.error {
            s.status_banner = Some(error.clone());
        }
        if self.live.len() > 1 {
            s.machines = self
                .live
                .iter()
                .filter_map(|w| MachineRow::from_state(&w.state, &self.live))
                .collect();
            if let Some(row) = s.machines.first() {
                s.host_label.clone_from(&row.label);
            }
        }
        s.paired = None;
        s
    }
}

pub(crate) fn spawn(
    path: PathBuf,
    platform: Arc<dyn PlatformIos>,
    connector: Arc<dyn RemoteNamespaceConnector>,
    on_state: impl Fn(MobileUiState) + Send + 'static,
) -> Dispatch {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut factory = Factory {
        platform,
        connector,
        tx: tx.downgrade(),
        next: 0,
    };
    std::thread::spawn(move || {
        let saved = restore(&path);
        let unreadable = saved.is_err();
        let mut machines = Machines {
            live: saved
                .unwrap_or_default()
                .into_iter()
                .map(|h| factory.start(Some(h)))
                .collect(),
            spare: factory.start(None),
            factory,
            path,
            selection: 1,
            unreadable,
            background: false,
            error: unreadable.then(|| "Could not read saved machines. Pairings preserved.".into()),
        };
        let mut last = machines.project();
        on_state(last.clone());
        while let Some(event) = rx.blocking_recv() {
            let result = match event {
                Event::State(id, state) => machines.update(id, *state),
                Event::Action(scope, action) => machines.action(scope, action),
            };
            if result.is_err() {
                machines.error = Some("Could not save machines. Previous selection kept.".into());
            }
            let next = machines.project();
            if next != last {
                last = next.clone();
                on_state(next);
            }
        }
    });
    Arc::new(move |scope, a| {
        let _ = tx.send(Event::Action(scope, a));
    })
}

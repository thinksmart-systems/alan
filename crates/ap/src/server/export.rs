//! Wire ids belong to one attachment. A private fid survives until the owner
//! consumes it, regardless of whether the peer can still receive a reply.

use super::{ErrorCode, Fid, InProcessTransport, Request, Response, WireTag};
use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};
use tokio::sync::{Mutex, watch};
use tokio::task::{JoinHandle, JoinSet};

struct Slot {
    private: Fid,
    state: Mutex<Phase>,
    cancel: tokio::sync::Notify,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Binding,
    Bound,
    Released,
}

#[derive(Default)]
pub(super) struct Bindings(StdMutex<HashMap<Fid, Arc<Slot>>>);

impl Bindings {
    fn get(&self, wire: Fid) -> Option<Arc<Slot>> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&wire)
            .cloned()
    }

    async fn resolve(&self, wire: Fid) -> Result<Fid, ErrorCode> {
        match self.get(wire) {
            Some(slot) if *slot.state.lock().await == Phase::Bound => Ok(slot.private),
            Some(_) => Err(ErrorCode::NotFound),
            None if wire == Fid::ROOT => Ok(Fid::ROOT),
            None => Err(ErrorCode::NotFound),
        }
    }

    // Reserve before the first await. Later requests queue on this slot,
    // never on a lock covering the entire connection.
    async fn bind(
        &self,
        transport: &InProcessTransport,
        wire: Fid,
        request: impl FnOnce(Fid) -> Request,
    ) -> Result<Response, ErrorCode> {
        let private = Fid::fresh();
        let slot = Arc::new(Slot {
            private,
            state: Mutex::new(Phase::Binding),
            cancel: tokio::sync::Notify::new(),
        });
        let mut phase = slot.state.lock().await;
        {
            let mut slots = self.0.lock().unwrap_or_else(|e| e.into_inner());
            if slots.contains_key(&wire) {
                return Err(ErrorCode::BadRequest);
            }
            slots.insert(wire, slot.clone());
        }
        let result = tokio::select! {
            biased;
            _ = slot.cancel.notified() => return Err(ErrorCode::BadRequest),
            result = transport.call(request(private)) => result,
        };
        if result.is_ok() {
            *phase = Phase::Bound;
        } else {
            // An owner can bind before a failed reply. Its private identity
            // can never alias a subsequent allocation.
            let _ = transport.call(Request::Discard { fid: private }).await;
            *phase = Phase::Released;
            self.forget(wire);
        }
        result
    }

    fn forget(&self, wire: Fid) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&wire);
    }

    pub(super) async fn call(
        &self,
        transport: &InProcessTransport,
        mut request: Request,
    ) -> Result<Response, ErrorCode> {
        match &mut request {
            Request::Create { fid, newfid, .. } | Request::Walk { fid, newfid, .. } => {
                if *newfid == Fid::ROOT {
                    return Err(ErrorCode::BadRequest);
                }
                *fid = self.resolve(*fid).await?;
                let wire = *newfid;
                self.bind(transport, wire, |private| {
                    match &mut request {
                        Request::Create { newfid, .. } | Request::Walk { newfid, .. } => {
                            *newfid = private
                        }
                        _ => unreachable!(),
                    }
                    request
                })
                .await
            }
            Request::Read { fid, .. } | Request::Stat { fid } => {
                // Stream reads can block. Do not keep a slot locked during IO.
                *fid = self.resolve(*fid).await?;
                transport.call(request).await
            }
            _ => {
                if let Request::Open { fid: Fid::ROOT, .. } = request
                    && self.get(Fid::ROOT).is_none()
                {
                    self.bind(transport, Fid::ROOT, |newfid| Request::Walk {
                        fid: Fid::ROOT,
                        newfid,
                        names: vec![],
                    })
                    .await?;
                }
                let terminal = matches!(request, Request::Clunk { .. } | Request::Discard { .. });
                let fid = match &mut request {
                    Request::Open { fid, .. }
                    | Request::Write { fid, .. }
                    | Request::Clunk { fid }
                    | Request::Discard { fid }
                    | Request::Remove { fid } => fid,
                    _ => unreachable!(),
                };
                let wire = *fid;
                let Some(slot) = self.get(wire) else {
                    return match request {
                        Request::Clunk { fid: Fid::ROOT } => Ok(Response::Clunk),
                        Request::Discard { fid: Fid::ROOT } => Ok(Response::Discard),
                        _ => Err(ErrorCode::NotFound),
                    };
                };
                if terminal {
                    slot.cancel.notify_one();
                }
                let mut phase = slot.state.lock().await;
                *fid = slot.private;
                if *phase == Phase::Released || (*phase == Phase::Binding && !terminal) {
                    return Err(ErrorCode::NotFound);
                }
                // Transfer responsibility before polling a commit. A lost
                // response, including a commit error, cannot trigger a retry.
                if terminal {
                    let pending = *phase == Phase::Binding;
                    *phase = Phase::Released;
                    self.forget(wire);
                    if pending {
                        // A clunk racing an unfinished walk is a cancellation,
                        // never a commit. Some owners clean up on future drop.
                        return match transport.call(Request::Discard { fid: slot.private }).await {
                            Ok(Response::Discard) | Err(ErrorCode::NotFound) => {
                                Ok(if matches!(request, Request::Clunk { .. }) {
                                    Response::Clunk
                                } else {
                                    Response::Discard
                                })
                            }
                            Err(error) => Err(error),
                            _ => Err(ErrorCode::Io),
                        };
                    }
                }
                let result = transport.call(request).await;
                if matches!(result, Ok(Response::Remove)) {
                    *phase = Phase::Released;
                    self.forget(wire);
                }
                result
            }
        }
    }
}

type Reply = (WireTag, Result<Response, ErrorCode>);

pub(super) struct Calls {
    pub(super) running: JoinSet<Reply>,
    pub(super) bindings: Arc<Bindings>,
    pub(super) stop: watch::Sender<()>,
    transport: InProcessTransport,
}

impl Calls {
    pub(super) fn new(transport: InProcessTransport) -> Self {
        Self {
            running: JoinSet::new(),
            bindings: Arc::default(),
            stop: watch::channel(()).0,
            transport,
        }
    }

    pub(super) fn finish(&mut self) -> JoinHandle<()> {
        // Drain in an independent task so cancellation of the exporter itself
        // cannot cancel a submitted commit or orphan a late walk/create.
        self.stop.send_replace(());
        let mut running = std::mem::take(&mut self.running);
        let bindings = std::mem::take(&mut self.bindings);
        let transport = self.transport.clone();
        tokio::spawn(async move {
            while running.join_next().await.is_some() {}
            let slots = std::mem::take(&mut *bindings.0.lock().unwrap_or_else(|e| e.into_inner()));
            for slot in slots.into_values() {
                let _ = transport.call(Request::Discard { fid: slot.private }).await;
            }
        })
    }
}

impl Drop for Calls {
    fn drop(&mut self) {
        if !self.running.is_empty()
            || !self
                .bindings
                .0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty()
        {
            drop(self.finish());
        }
    }
}

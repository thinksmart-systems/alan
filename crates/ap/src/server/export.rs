//! Wire ids belong to one attachment. A private fid survives until the owner
//! consumes it, regardless of whether the peer can still receive a reply.

use super::{ErrorCode, Fid, InProcessTransport, Request, Response, WireTag};
use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};
use tokio::sync::{Mutex, Semaphore, watch};
use tokio::task::{JoinHandle, JoinSet};

struct Slot {
    private: Fid,
    state: Mutex<Phase>,
    cancel: watch::Sender<bool>,
}

impl Slot {
    async fn cancelled(&self) {
        let _ = self
            .cancel
            .subscribe()
            .wait_for(|cancelled| *cancelled)
            .await;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Binding,
    Bound,
    Released,
}

// Keep a busy connection from accumulating unbounded blocked calls,
// unpublished bindings or documents. Release never requires a spare fid.
pub(super) const MAX_IN_FLIGHT: usize = 256;
const MAX_FIDS: usize = 4096;
const MAX_PENDING: usize = 128;
const MAX_BUFFERED_BYTES: usize = 128 << 20;

pub(super) struct Bindings {
    slots: StdMutex<HashMap<Fid, Arc<Slot>>>,
    pending: Semaphore,
    budget: Arc<Semaphore>,
    max_fids: usize,
}

impl Default for Bindings {
    fn default() -> Self {
        Self::with_limits(MAX_FIDS, MAX_PENDING, MAX_BUFFERED_BYTES)
    }
}

impl Bindings {
    fn with_limits(max_fids: usize, pending: usize, bytes: usize) -> Self {
        Self {
            slots: StdMutex::default(),
            pending: Semaphore::new(pending),
            budget: Arc::new(Semaphore::new(bytes)),
            max_fids,
        }
    }

    fn get(&self, wire: Fid) -> Option<Arc<Slot>> {
        self.slots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&wire)
            .cloned()
    }

    async fn resolve(&self, wire: Fid) -> Result<Option<Arc<Slot>>, ErrorCode> {
        match self.get(wire) {
            Some(slot) if *slot.state.lock().await == Phase::Bound => Ok(Some(slot)),
            Some(_) => Err(ErrorCode::NotFound),
            None if wire == Fid::ROOT => Ok(None),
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
        let _pending = self
            .pending
            .try_acquire()
            .map_err(|_| ErrorCode::RateLimited)?;
        let private = Fid::fresh();
        let slot = Arc::new(Slot {
            private,
            state: Mutex::new(Phase::Binding),
            cancel: watch::channel(false).0,
        });
        let mut phase = slot.state.lock().await;
        {
            let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
            if slots.contains_key(&wire) {
                return Err(ErrorCode::BadRequest);
            }
            if slots.len() >= self.max_fids {
                return Err(ErrorCode::RateLimited);
            }
            slots.insert(wire, slot.clone());
        }
        let result = tokio::select! {
            biased;
            _ = slot.cancelled() => return Err(ErrorCode::BadRequest),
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
        self.slots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&wire);
    }

    pub(super) async fn call(
        &self,
        transport: &InProcessTransport,
        request: Request,
    ) -> Result<Response, ErrorCode> {
        crate::document::BUFFER_BUDGET
            .scope(self.budget.clone(), self.dispatch(transport, request))
            .await
    }

    async fn dispatch(
        &self,
        transport: &InProcessTransport,
        mut request: Request,
    ) -> Result<Response, ErrorCode> {
        // Cap before asking a service to allocate memory.
        if let Request::Read { count, .. } = &mut request {
            *count = (*count).min(super::MAX_WIRE_PAYLOAD_CHUNK_BYTES as u32);
        }
        match &mut request {
            Request::Create { fid, newfid, .. } | Request::Walk { fid, newfid, .. } => {
                if *newfid == Fid::ROOT {
                    return Err(ErrorCode::BadRequest);
                }
                if let Some(parent) = self.resolve(*fid).await? {
                    *fid = parent.private;
                }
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
                // A stream can stay parked forever. Releasing its fid must
                // free every waiting call without closing the attachment.
                let Some(slot) = self.resolve(*fid).await? else {
                    return transport.call(request).await;
                };
                *fid = slot.private;
                tokio::select! {
                    biased;
                    _ = slot.cancelled() => Err(ErrorCode::NotFound),
                    result = transport.call(request) => result,
                }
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
                    slot.cancel.send_replace(true);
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
                    slot.cancel.send_replace(true);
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
            let slots =
                std::mem::take(&mut *bindings.slots.lock().unwrap_or_else(|e| e.into_inner()));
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
                .slots
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty()
        {
            drop(self.finish());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{OpenMode, reference::MemFs};

    #[tokio::test]
    async fn one_attachment_cannot_spend_anothers_slots_or_document_bytes() {
        let fs = InProcessTransport::new(Arc::new(MemFs::new()));
        let a = Bindings::with_limits(2, 1, 4);
        let b = Bindings::with_limits(1, 1, 4);
        let f = Fid::new(1);
        let g = Fid::new(2);
        let walk = |newfid| Request::Walk {
            fid: Fid::ROOT,
            newfid,
            names: vec!["submit".into()],
        };
        let open = |fid| Request::Open {
            fid,
            mode: OpenMode::Write,
        };
        let write = |fid, offset| Request::Write {
            fid,
            offset,
            data: b"42".to_vec(),
        };
        let pending = a.pending.try_acquire().unwrap();
        assert_eq!(a.call(&fs, walk(f)).await, Err(ErrorCode::RateLimited));
        drop(pending);
        for conn in [&a, &b] {
            conn.call(&fs, walk(f)).await.unwrap();
            conn.call(&fs, open(f)).await.unwrap();
            conn.call(&fs, write(f, 2)).await.unwrap();
            conn.call(&fs, write(f, 2)).await.unwrap();
            assert_eq!(conn.budget.available_permits(), 0);
        }
        a.call(&fs, walk(g)).await.unwrap();
        a.call(&fs, open(g)).await.unwrap();
        assert_eq!(
            a.call(&fs, walk(Fid::new(3))).await,
            Err(ErrorCode::RateLimited)
        );
        assert_eq!(a.call(&fs, write(g, 0)).await, Err(ErrorCode::RateLimited));
        a.call(&fs, Request::Discard { fid: f }).await.unwrap();
        // Restored credit does not revive a rejected document. MemFs
        // reports the original error on write and accepts a clean release.
        assert_eq!(a.call(&fs, write(g, 0)).await, Err(ErrorCode::BadRequest));
        assert_eq!(
            a.call(&fs, Request::Clunk { fid: g }).await,
            Ok(Response::Clunk)
        );
        assert_eq!(a.budget.available_permits(), 4);
        assert_eq!(b.budget.available_permits(), 0);
        a.call(&fs, walk(f)).await.unwrap();
        a.call(&fs, open(f)).await.unwrap();
        a.call(&fs, write(f, 0)).await.unwrap();
        a.call(&fs, Request::Clunk { fid: f }).await.unwrap();
        b.call(&fs, Request::Discard { fid: f }).await.unwrap();
        assert_eq!(a.budget.available_permits(), 4);
        assert_eq!(b.budget.available_permits(), 4);
    }
}

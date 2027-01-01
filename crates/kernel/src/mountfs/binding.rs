//! A pending operation owns one private backing fid until transfer.
use super::{ErrorCode, Fid, Request, Resolved, Response, State};
use std::{sync::Arc, time::Duration};
use tokio::sync::Mutex;

const CLEANUP_TIMEOUT: Duration = Duration::from_secs(1);

pub(super) struct PendingBinding {
    state: Arc<Mutex<State>>,
    outer_fid: Fid,
    resolved: Resolved,
    fid: Option<Fid>,
}

async fn cleanup(state: Arc<Mutex<State>>, outer_fid: Fid, resolved: Resolved, fid: Fid) -> bool {
    let mut state = state.lock().await;
    let owned = state
        .fids
        .get(&outer_fid)
        .is_some_and(|entry| entry.owns(fid));
    if owned {
        state.fids.remove(&outer_fid);
    }
    drop(state);
    let _ = resolved.call(Request::Discard { fid }).await;
    owned
}

impl PendingBinding {
    pub(super) fn new(
        state: Arc<Mutex<State>>,
        outer_fid: Fid,
        resolved: Resolved,
        fid: Fid,
    ) -> Self {
        Self {
            state,
            outer_fid,
            resolved,
            fid: Some(fid),
        }
    }

    pub(super) fn transfer(&mut self) {
        self.fid = None;
    }

    pub(super) async fn wait(
        &self,
        cancelled: &mut tokio::sync::oneshot::Receiver<()>,
    ) -> Option<Result<Response, ErrorCode>> {
        let newfid = self.fid?;
        tokio::select! {
            biased;
            _ = cancelled => None,
            result = self.resolved.call(Request::Walk {
                fid: Fid::ROOT, newfid,
                names: self.resolved.rel.clone(),
            }) => Some(result),
        }
    }

    pub(super) async fn close_backing(&self) {
        if let Some(fid) = self.fid {
            let _ = tokio::time::timeout(
                CLEANUP_TIMEOUT,
                self.resolved.call(Request::Discard { fid }),
            )
            .await;
        }
    }

    pub(super) async fn close(&mut self) -> bool {
        let owned = if let Some(fid) = self.fid {
            tokio::time::timeout(
                CLEANUP_TIMEOUT,
                cleanup(
                    self.state.clone(),
                    self.outer_fid,
                    self.resolved.clone(),
                    fid,
                ),
            )
            .await
            .unwrap_or(false)
        } else {
            false
        };
        self.fid = None;
        owned
    }
}

impl Drop for PendingBinding {
    fn drop(&mut self) {
        if let Some(fid) = self.fid.take() {
            let state = self.state.clone();
            let resolved = self.resolved.clone();
            let outer_fid = self.outer_fid;
            tokio::spawn(async move {
                let _ =
                    tokio::time::timeout(CLEANUP_TIMEOUT, cleanup(state, outer_fid, resolved, fid))
                        .await;
            });
        }
    }
}

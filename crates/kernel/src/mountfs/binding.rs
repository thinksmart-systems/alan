//! A pending operation owns one private backing fid until transfer.
use super::{ErrorCode, Fid, Request, Resolved, Response, State};
use std::{sync::Arc, time::Duration};
use tokio::sync::Mutex;

const CLEANUP_TIMEOUT: Duration = Duration::from_secs(1);

pub(super) struct PendingBinding {
    state: Arc<Mutex<State>>,
    outer_fid: Fid,
    resolved: Option<Resolved>,
    fid: Option<Fid>,
}

async fn cleanup(
    state: Arc<Mutex<State>>,
    outer_fid: Fid,
    resolved: Option<Resolved>,
    fid: Fid,
) -> bool {
    let mut state = state.lock().await;
    let owned = state
        .fids
        .get(&outer_fid)
        .is_some_and(|entry| entry.owns(fid));
    if owned {
        state.fids.remove(&outer_fid);
    }
    drop(state);
    if let Some(resolved) = resolved {
        let _ = resolved.call(Request::Discard { fid }).await;
    }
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
            resolved: Some(resolved),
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
        let resolved = self.resolved.as_ref()?;
        tokio::select! {
            biased;
            _ = cancelled => None,
            result = resolved.call(Request::Walk {
                fid: Fid::ROOT, newfid,
                names: resolved.rel.clone(),
            }) => Some(result),
        }
    }

    // A definite miss bound nothing. IO failures can arrive after a bind.
    // Keep the outer reservation for union fallback but never send the same
    // cleanup again when the last candidate has already been released.
    pub(super) async fn rejected(&mut self, result: Result<Response, ErrorCode>) {
        if !matches!(result, Err(ErrorCode::NotFound))
            && let (Some(fid), Some(resolved)) = (self.fid, self.resolved.as_ref())
        {
            let _ = tokio::time::timeout(CLEANUP_TIMEOUT, resolved.call(Request::Discard { fid }))
                .await;
        }
        self.resolved = None;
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

//! Process-local runtime health counters and lightweight instrumentation wrappers
//! exported alongside `/mnt/metrics/summary.json`.

use std::collections::BTreeSet;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Instant;

use alan_ap::{ErrorCode, Fid, FileKind, FileServer, Offset, OpenMode, Qid, Stat};
use alan_kernel::MountFs;
use async_trait::async_trait;
use serde_json::{Value, json};

const SLOW_DESKTOPFS_PLATFORM_PROBE_MS: u64 = 200;

static DESKTOPFS_PLATFORM_CALLS_TOTAL: AtomicU64 = AtomicU64::new(0);
static REMOTE_OPEN_FIDS: AtomicU64 = AtomicU64::new(0);

/// Point-in-time snapshot of low-overhead runtime health counters and gauges.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RuntimeHealthSnapshot {
    pub system1_routing_failures_total: u64,
    pub sandbox_profile_build_slow_total: u64,
    pub sandbox_profile_build_last_ms: u64,
    pub desktopfs_platform_calls_total: u64,
    pub remote_open_fids: u64,
}

impl RuntimeHealthSnapshot {
    /// Sample current atomic counters without acquiring locks or performing I/O.
    pub(crate) fn capture() -> Self {
        Self {
            system1_routing_failures_total:
                alan_agent_engine::MemoryRoutingMode::system1_routing_failures_total(),
            sandbox_profile_build_slow_total:
                alan_agent_engine::tools::Sandbox::sandbox_profile_build_slow_total(),
            sandbox_profile_build_last_ms:
                alan_agent_engine::tools::Sandbox::sandbox_profile_build_last_ms(),
            desktopfs_platform_calls_total: desktopfs_platform_calls_total(),
            remote_open_fids: remote_open_fids(),
        }
    }

    /// Render the snapshot as a strictly additive JSON object.
    pub(crate) fn to_json(self) -> Value {
        json!({
            "system1_routing_failures_total": self.system1_routing_failures_total,
            "sandbox_profile_build_slow_total": self.sandbox_profile_build_slow_total,
            "sandbox_profile_build_last_ms": self.sandbox_profile_build_last_ms,
            "desktopfs_platform_calls_total": self.desktopfs_platform_calls_total,
            "remote_open_fids": self.remote_open_fids,
        })
    }
}

/// Total `DesktopFs` platform backend calls observed in this process.
pub(crate) fn desktopfs_platform_calls_total() -> u64 {
    DESKTOPFS_PLATFORM_CALLS_TOTAL.load(Ordering::Relaxed)
}

/// Current count of open fids across active attached remote namespaces.
pub(crate) fn remote_open_fids() -> u64 {
    REMOTE_OPEN_FIDS.load(Ordering::Relaxed)
}

/// Instrument one `DesktopFs` platform backend call and emit a structured warning if slow.
pub(crate) async fn track_desktopfs_platform_call<T>(
    op: &'static str,
    fut: impl Future<Output = T>,
) -> T {
    let started = Instant::now();
    let total = DESKTOPFS_PLATFORM_CALLS_TOTAL.fetch_add(1, Ordering::Relaxed) + 1;
    let out = fut.await;
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    if elapsed_ms > SLOW_DESKTOPFS_PLATFORM_PROBE_MS {
        tracing::warn!(
            target: "alan::desktopfs::platform",
            op,
            elapsed_ms,
            desktopfs_platform_calls_total = total,
            "desktopfs platform probe exceeded latency budget"
        );
    }
    out
}

/// Lightweight `FileServer` wrapper tracking open non-root fids on one attached remote namespace.
pub(crate) struct TrackedRemoteNamespace {
    inner: Arc<MountFs>,
    open_fids: StdMutex<BTreeSet<Fid>>,
}

impl TrackedRemoteNamespace {
    pub(crate) fn new(inner: Arc<MountFs>) -> Self {
        Self {
            inner,
            open_fids: StdMutex::new(BTreeSet::new()),
        }
    }

    fn track(&self, fid: Fid) {
        if fid != Fid::ROOT
            && self
                .open_fids
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(fid)
        {
            REMOTE_OPEN_FIDS.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn untrack(&self, fid: Fid) {
        if fid != Fid::ROOT
            && self
                .open_fids
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&fid)
        {
            let _ = REMOTE_OPEN_FIDS.try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
                Some(v.saturating_sub(1))
            });
        }
    }

    pub(crate) fn open_fid_count(&self) -> usize {
        self.open_fids
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .len()
    }

    pub(crate) fn release_all(&self) -> Vec<Fid> {
        let drained: Vec<Fid> =
            std::mem::take(&mut *self.open_fids.lock().unwrap_or_else(|p| p.into_inner()))
                .into_iter()
                .collect();
        if !drained.is_empty() {
            let n = drained.len() as u64;
            let _ = REMOTE_OPEN_FIDS.try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
                Some(v.saturating_sub(n))
            });
        }
        drained
    }
}

impl Drop for TrackedRemoteNamespace {
    fn drop(&mut self) {
        let _ = self.release_all();
    }
}

#[async_trait]
impl FileServer for TrackedRemoteNamespace {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        let qid = self.inner.walk(fid, newfid, names).await?;
        self.track(newfid);
        Ok(qid)
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        self.inner.open(fid, mode).await
    }

    async fn read(&self, fid: Fid, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        self.inner.read(fid, offset, count).await
    }

    async fn write(&self, fid: Fid, offset: Offset, data: &[u8]) -> Result<u32, ErrorCode> {
        self.inner.write(fid, offset, data).await
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        self.inner.stat(fid).await
    }

    async fn create(
        &self,
        fid: Fid,
        newfid: Fid,
        name: &str,
        kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        let qid = self.inner.create(fid, newfid, name, kind).await?;
        self.track(newfid);
        Ok(qid)
    }

    async fn remove(&self, fid: Fid) -> Result<(), ErrorCode> {
        let res = self.inner.remove(fid).await;
        if !matches!(res, Err(ErrorCode::BadRequest | ErrorCode::NotFound)) {
            self.untrack(fid);
        }
        res
    }

    async fn discard(&self, fid: Fid) -> Result<(), ErrorCode> {
        let res = self.inner.discard(fid).await;
        self.untrack(fid);
        res
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        let res = self.inner.clunk(fid).await;
        self.untrack(fid);
        res
    }
}

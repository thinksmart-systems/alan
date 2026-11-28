//! Runtime role projection (ADR-0064 §4, Slice 4.3).
//!
//! A role target (`accounts/<account>/call/<model>` or `pools/<pool>`) is
//! projected into a Process namespace by mounting a [`SubtreeFs`] re-rooted at
//! that target onto `/mnt/llm/<role>`. Switching a role is a rebind; withholding
//! a capability is the *omission* of that mount (the path then resolves inside
//! the shared `/mnt/llm` tree, where role names do not exist → `NotFound`).

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use alan_ap::{ErrorCode, Fid, FileKind, FileServer, Offset, OpenMode, Qid, Stat};
use alan_kernel::{Access, LiveNamespace};
use async_trait::async_trait;

/// A process-global allocator for fids bound in the wrapped inner tree.
///
/// Two [`SubtreeFs`] views over the same shared `LlmFs` must never send the same
/// `newfid` into the inner server; a high, monotonically increasing base keeps
/// them disjoint from the kernel's own backing-fid allocator.
static NEXT_INNER: AtomicU64 = AtomicU64::new(1 << 40);

fn alloc_inner() -> Fid {
    Fid(NEXT_INNER.fetch_add(1, Ordering::Relaxed))
}

/// `/mnt/llm/<role>`: a callable subtree re-rooted from a shared `LlmFs`.
pub(crate) struct SubtreeFs {
    inner: Arc<dyn FileServer>,
    prefix: Vec<String>,
    state: tokio::sync::Mutex<SubtreeState>,
}

struct SubtreeState {
    /// Inner fid bound at the prefix directory (lazily walked from `ROOT`).
    root: Option<Fid>,
    /// Outer fid -> inner fid translation.
    fids: HashMap<Fid, Fid>,
}

impl SubtreeFs {
    /// Re-root `inner` at the components of `target` (for example
    /// `accounts/<acc>/call/<model>`).
    pub(crate) fn new(inner: Arc<dyn FileServer>, target: &str) -> Self {
        let prefix = target
            .split('/')
            .filter(|component| !component.is_empty())
            .map(str::to_string)
            .collect();
        Self {
            inner,
            prefix,
            state: tokio::sync::Mutex::new(SubtreeState {
                root: None,
                fids: HashMap::new(),
            }),
        }
    }

    /// Resolve the inner fid for the prefix directory, walking lazily once.
    async fn inner_root(&self, state: &mut SubtreeState) -> Result<Fid, ErrorCode> {
        if let Some(root) = state.root {
            return Ok(root);
        }
        let root = alloc_inner();
        self.inner
            .walk(Fid::ROOT, root, &self.prefix)
            .await
            .map_err(|_| ErrorCode::NotFound)?;
        state.root = Some(root);
        Ok(root)
    }

    /// Translate an outer fid to its inner fid (mapping `ROOT` to the prefix root).
    async fn translate(&self, state: &mut SubtreeState, fid: Fid) -> Result<Fid, ErrorCode> {
        if fid == Fid::ROOT {
            return self.inner_root(state).await;
        }
        state.fids.get(&fid).copied().ok_or(ErrorCode::NotFound)
    }
}

#[async_trait]
impl FileServer for SubtreeFs {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        let mut state = self.state.lock().await;
        let src = self.translate(&mut state, fid).await?;
        let inner_new = alloc_inner();
        let qid = self.inner.walk(src, inner_new, names).await?;
        state.fids.insert(newfid, inner_new);
        Ok(qid)
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        let mut state = self.state.lock().await;
        let inner = self.translate(&mut state, fid).await?;
        self.inner.open(inner, mode).await
    }

    async fn read(&self, fid: Fid, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        let mut state = self.state.lock().await;
        let inner = self.translate(&mut state, fid).await?;
        self.inner.read(inner, offset, count).await
    }

    async fn write(&self, fid: Fid, offset: Offset, data: &[u8]) -> Result<u32, ErrorCode> {
        let mut state = self.state.lock().await;
        let inner = self.translate(&mut state, fid).await?;
        self.inner.write(inner, offset, data).await
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        let mut state = self.state.lock().await;
        let inner = self.translate(&mut state, fid).await?;
        self.inner.stat(inner).await
    }

    async fn create(
        &self,
        fid: Fid,
        newfid: Fid,
        name: &str,
        kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        let mut state = self.state.lock().await;
        let src = self.translate(&mut state, fid).await?;
        let inner_new = alloc_inner();
        let qid = self.inner.create(src, inner_new, name, kind).await?;
        state.fids.insert(newfid, inner_new);
        Ok(qid)
    }

    async fn remove(&self, fid: Fid) -> Result<(), ErrorCode> {
        let mut state = self.state.lock().await;
        let inner = self.translate(&mut state, fid).await?;
        state.fids.remove(&fid);
        self.inner.remove(inner).await
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        let mut state = self.state.lock().await;
        let Some(inner) = state.fids.remove(&fid) else {
            return Ok(());
        };
        self.inner.clunk(inner).await
    }
}

/// Apply configured role binds onto a Process namespace.
///
/// Each bound role mounts a re-rooted [`SubtreeFs`] at `/mnt/llm/<role>`;
/// unbound roles are simply not mounted, withholding that capability. This is
/// idempotent per namespace because it replaces any prior role mount.
pub(crate) fn apply_role_binds(
    namespace: &LiveNamespace,
    llmfs: Arc<alan_llmfs::LlmFs>,
    roles: &crate::connection::store::RolesFile,
) {
    for role in crate::connection::store::ROLE_NAMES {
        let path = format!("/mnt/llm/{role}");
        match roles.get(role) {
            Some(target) => {
                let view = SubtreeFs::new(llmfs.clone(), &target.target);
                namespace.replace_mount(
                    &path,
                    alan_ap::InProcessTransport::new(Arc::new(view)),
                    Access::ReadWrite,
                );
            }
            None => namespace.unmount(&path),
        }
    }
}

#[cfg(test)]
#[path = "roles_tests.rs"]
mod tests;

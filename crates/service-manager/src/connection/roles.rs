//! Runtime role projection (ADR-0065 §4, Slice 4.3).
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
    root: tokio::sync::OnceCell<Fid>,
    fids: tokio::sync::Mutex<HashMap<Fid, (Fid, bool)>>,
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
            root: tokio::sync::OnceCell::new(),
            fids: tokio::sync::Mutex::new(HashMap::new()),
        }
    }

    async fn translate(&self, fid: Fid) -> Result<Fid, ErrorCode> {
        if fid == Fid::ROOT {
            return self
                .root
                .get_or_try_init(|| async {
                    let root = alloc_inner();
                    self.inner.walk(Fid::ROOT, root, &self.prefix).await?;
                    Ok(root)
                })
                .await
                .copied();
        }
        self.fids
            .lock()
            .await
            .get(&fid)
            .and_then(|(inner, ready)| ready.then_some(*inner))
            .ok_or(ErrorCode::NotFound)
    }

    async fn reserve(&self, fid: Fid) -> Result<Fid, ErrorCode> {
        let mut fids = self.fids.lock().await;
        if fid == Fid::ROOT || fids.contains_key(&fid) {
            return Err(ErrorCode::BadRequest);
        }
        let inner = alloc_inner();
        fids.insert(fid, (inner, false));
        Ok(inner)
    }

    async fn finish(
        &self,
        fid: Fid,
        inner: Fid,
        result: Result<Qid, ErrorCode>,
    ) -> Result<Qid, ErrorCode> {
        {
            let mut fids = self.fids.lock().await;
            if fids.get(&fid) == Some(&(inner, false)) {
                if result.is_ok() {
                    fids.insert(fid, (inner, true));
                } else {
                    fids.remove(&fid);
                }
                return result;
            }
        }
        if result.is_ok() {
            let _ = self.inner.clunk(inner).await;
        }
        Err(ErrorCode::NotFound)
    }
}

#[async_trait]
impl FileServer for SubtreeFs {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        let src = self.translate(fid).await?;
        let inner_new = self.reserve(newfid).await?;
        let result = self.inner.walk(src, inner_new, names).await;
        self.finish(newfid, inner_new, result).await
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        let inner = self.translate(fid).await?;
        self.inner.open(inner, mode).await
    }

    async fn read(&self, fid: Fid, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        let inner = self.translate(fid).await?;
        self.inner.read(inner, offset, count).await
    }

    async fn write(&self, fid: Fid, offset: Offset, data: &[u8]) -> Result<u32, ErrorCode> {
        let inner = self.translate(fid).await?;
        self.inner.write(inner, offset, data).await
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        let inner = self.translate(fid).await?;
        self.inner.stat(inner).await
    }

    async fn create(
        &self,
        fid: Fid,
        newfid: Fid,
        name: &str,
        kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        let src = self.translate(fid).await?;
        let inner_new = self.reserve(newfid).await?;
        let result = self.inner.create(src, inner_new, name, kind).await;
        self.finish(newfid, inner_new, result).await
    }

    async fn remove(&self, fid: Fid) -> Result<(), ErrorCode> {
        if fid == Fid::ROOT {
            return Err(ErrorCode::NoAccess);
        }
        let entry = self.fids.lock().await.remove(&fid);
        match entry {
            Some((inner, true)) => self.inner.remove(inner).await,
            _ => Err(ErrorCode::NotFound),
        }
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        let entry = self.fids.lock().await.remove(&fid);
        let Some((inner, true)) = entry else {
            return Ok(());
        };
        self.inner.clunk(inner).await
    }
}

/// Role handles admitted for one Agent Process.
#[derive(Clone, Default)]
pub(crate) struct RoleMounts {
    llmfs: Option<Arc<alan_llmfs::LlmFs>>,
    roles: Vec<(&'static str, String, Access)>,
}

impl RoleMounts {
    pub(crate) fn root(
        llmfs: Arc<alan_llmfs::LlmFs>,
        configured: &super::store::RolesFile,
    ) -> Self {
        let roles = super::store::ROLE_NAMES
            .into_iter()
            .filter_map(|role| {
                let target = &configured.get(role)?.target;
                let path = match target.split_once("/call/") {
                    Some((account, model))
                        if account.starts_with("accounts/") && model.contains('/') =>
                    {
                        super::store::RoleTarget::account_call(
                            account.trim_start_matches("accounts/"),
                            model,
                        )
                        .target
                    }
                    _ => target.clone(),
                };
                Some((role, path, Access::ReadWrite))
            })
            .collect();
        Self {
            llmfs: Some(llmfs),
            roles,
        }
    }

    pub(crate) fn narrow(&self, child: &alan_kernel::Namespace) -> Self {
        let roles = self
            .roles
            .iter()
            .filter_map(|(role, target, parent_access)| {
                let granted = child.resolve(&format!("/mnt/llm/{role}")).ok()?;
                if !granted.rel.is_empty() {
                    return None;
                }
                let access =
                    if granted.access == Access::ReadOnly || *parent_access == Access::ReadOnly {
                        Access::ReadOnly
                    } else {
                        Access::ReadWrite
                    };
                Some((*role, target.clone(), access))
            })
            .collect();
        Self {
            llmfs: self.llmfs.clone(),
            roles,
        }
    }

    pub(crate) fn mount(&self, namespace: &LiveNamespace) {
        for role in super::store::ROLE_NAMES {
            namespace.unmount(&format!("/mnt/llm/{role}"));
        }
        if let Some(llmfs) = self.llmfs.as_ref() {
            for (role, target, access) in &self.roles {
                let view = SubtreeFs::new(Arc::new(llmfs.operation_view()), target);
                namespace.replace_mount(
                    &format!("/mnt/llm/{role}"),
                    alan_ap::InProcessTransport::new(Arc::new(view)),
                    *access,
                );
            }
        }
    }
}

pub(crate) fn apply_role_binds(
    namespace: &LiveNamespace,
    llmfs: Arc<alan_llmfs::LlmFs>,
    roles: &super::store::RolesFile,
) {
    RoleMounts::root(llmfs, roles).mount(namespace);
}

#[cfg(test)]
#[path = "roles_tests.rs"]
mod tests;

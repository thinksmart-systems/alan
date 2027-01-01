//! Store orchestration for the pure-`aP` Memory (`/mnt/mem`) Desktop Tile.

use crate::desktop::Target;
use crate::state::Store;
use crate::worker::Intent;

use super::types::{MemoryIntent, MemoryOp, MemoryUpdate};

impl Store {
    /// Open or focus the singleton `Memory` (`/mnt/mem`) Desktop Tile.
    pub fn open_memory(&self) {
        self.desktop.menu.set(None);
        self.memory_open.set(true);
        self.open_tile(Target::Memory, false);
        self.refresh_memory_ap();
    }

    /// Open the `Memory` Desktop Tile focused on a specific domain (e.g. from Morning Brief).
    pub fn open_memory_for(&self, domain: String) {
        self.desktop.menu.set(None);
        self.memory.update(|m| {
            m.domain = domain;
            m.query.clear();
            m.hits.clear();
            m.doc_request_seq = m.doc_request_seq.wrapping_add(1);
            m.selected = None;
            m.doc_loading = false;
            m.doc_error = None;
        });
        self.memory_open.set(true);
        self.open_tile(Target::Memory, false);
        self.refresh_memory_ap();
    }

    /// Close the `Memory` Desktop Tile and invalidate any in-flight document read.
    pub fn close_memory(&self) {
        self.memory.update(|m| {
            m.doc_request_seq = m.doc_request_seq.wrapping_add(1);
            m.doc_loading = false;
        });
        self.memory_open.set(false);
        self.dismiss_target(&Target::Memory);
    }

    /// Close the currently inspected Memory document and invalidate any in-flight document read.
    pub fn close_memory_document(&self) {
        self.memory.update(|m| {
            m.doc_request_seq = m.doc_request_seq.wrapping_add(1);
            m.selected = None;
            m.doc_loading = false;
            m.doc_error = None;
        });
    }

    /// Derives the mounted Memory domain for `boot_key` (`project:<project_key>` when the Host
    /// is bound to a registered project, matching `crates/os-host/src/boot.rs::bind_product_memory`,
    /// otherwise `"default"`).
    pub(crate) fn memory_mount_domain_for_boot(&self, boot_key: &str) -> String {
        self.matched_project_for_instance(boot_key)
            .map(|p| format!("project:{}", p.project_key))
            .unwrap_or_else(|| "default".to_string())
    }

    /// Resolves the live Host boot key displayed by the `Memory` tile (never silently retargeting
    /// reads from a displayed list to a different focused Host).
    pub(crate) fn memory_bound_boot_key(&self) -> Option<String> {
        let bound = self.memory.with_untracked(|m| m.bound_boot.clone())?;
        self.is_live_boot_key(&bound).then_some(bound)
    }

    /// Reactive classification of `Memory`'s currently bound Host store access.
    pub(crate) fn memory_local_store_access(
        &self,
    ) -> crate::quartermaster::store::LocalStoreAccess {
        let Some(boot_key) = self.memory.with(|m| m.bound_boot.clone()) else {
            return crate::quartermaster::store::LocalStoreAccess::Unavailable;
        };
        self.local_store_access_for_boot(&boot_key, true)
    }

    /// Switch active Memory domain filter and refresh `/mnt/mem` over `aP` on the tile's bound Host.
    pub fn set_memory_domain(&self, domain: String) {
        self.memory.update(|m| {
            m.domain = domain;
        });
        self.refresh_bound_memory_ap();
    }

    /// Update the Memory search query and refresh BM25/CJK results over `aP` on the tile's bound Host.
    pub fn set_memory_query(&self, query: String) {
        self.memory.update(|m| {
            m.query = query;
        });
        self.refresh_bound_memory_ap();
    }

    /// Refresh `/mnt/mem` strictly on the tile's bound Host, failing closed when a previously
    /// bound Host disconnected instead of silently switching to another focused Host.
    pub fn refresh_bound_memory_ap(&self) {
        if let Some(key) = self.memory_bound_boot_key() {
            self.refresh_memory_ap_for_boot(key);
            return;
        }
        let had_bound = self.memory.with_untracked(|m| m.bound_boot.is_some());
        if had_bound {
            self.toast.set(Some((
                "The Host shown in Memory is no longer connected — refresh to rebind.".into(),
                false,
            )));
        } else {
            self.refresh_memory_ap();
        }
    }

    /// Refresh `Memory` keeping the currently displayed Host if it is still live,
    /// and rebinding to the active live Host only when unbound or after that Host disconnected.
    pub fn refresh_memory_preserving_live_bound(&self) {
        if let Some(key) = self.memory_bound_boot_key() {
            self.refresh_memory_ap_for_boot(key);
        } else {
            self.refresh_memory_ap();
        }
    }

    /// Refresh `/mnt/mem` entries (and BM25/CJK search hits when a query is set) over `aP`.
    pub fn refresh_memory_ap(&self) {
        let Some(key) = self.live_system_boot_key() else {
            self.memory.update(|m| {
                m.loading = true;
                m.error = None;
            });
            self.ensure_canonical_host_for_tile();
            return;
        };
        self.refresh_memory_ap_for_boot(key);
    }

    pub(crate) fn refresh_memory_ap_for_boot(&self, key: String) {
        let (domain, query) = self
            .memory
            .with_untracked(|m| (m.domain.clone(), m.query.clone()));
        let mount_domain = self.memory_mount_domain_for_boot(&key);
        let mut request_seq = 0;
        self.memory.update(|m| {
            let switched = m.bound_boot.as_deref() != Some(key.as_str());
            m.bound_boot = Some(key.clone());
            m.list_request_seq = m.list_request_seq.wrapping_add(1);
            request_seq = m.list_request_seq;
            m.loading = true;
            m.error = None;
            if switched {
                m.entries.clear();
                m.hits.clear();
                m.doc_request_seq = m.doc_request_seq.wrapping_add(1);
                m.selected = None;
                m.doc_loading = false;
                m.doc_error = None;
            }
        });
        self.send(Intent::Memory(MemoryIntent {
            key,
            op: MemoryOp::Refresh {
                request_seq,
                domain,
                mount_domain,
                query,
            },
        }));
    }

    /// Read a memory document directly from `/mnt/mem` over `aP` on the tile's bound Host.
    pub fn inspect_memory_ap(&self, domain: String, relative_path: String) {
        let ap_path = self.memory.with_untracked(|m| {
            m.entries
                .iter()
                .find(|e| e.domain == domain && e.relative_path == relative_path)
                .map(|e| e.ap_path.clone())
                .or_else(|| {
                    m.hits
                        .iter()
                        .find(|h| h.domain == domain && h.relative_path == relative_path)
                        .map(|h| {
                            super::ap_client::document_path(
                                &m.mount_root,
                                &h.domain,
                                &h.relative_path,
                            )
                        })
                })
        });
        let Some(key) = self.memory_bound_boot_key() else {
            let had_bound = self.memory.with_untracked(|m| m.bound_boot.is_some());
            if had_bound {
                self.toast.set(Some((
                    "The Host shown in Memory is no longer connected — refresh to rebind.".into(),
                    false,
                )));
            } else {
                self.ensure_canonical_host_for_tile();
            }
            return;
        };
        let mut request_seq = 0;
        self.memory.update(|m| {
            m.doc_request_seq = m.doc_request_seq.wrapping_add(1);
            request_seq = m.doc_request_seq;
            m.doc_loading = true;
            m.doc_error = None;
        });
        self.send(Intent::Memory(MemoryIntent {
            key,
            op: MemoryOp::ReadDocument {
                request_seq,
                domain,
                relative_path,
                ap_path,
            },
        }));
    }

    /// Apply a worker `MemoryUpdate` on the UI thread (ignoring stale cross-Host or superseded replies).
    pub(crate) fn apply_memory_update(&self, update: MemoryUpdate) {
        match update {
            MemoryUpdate::Loaded {
                key,
                request_seq,
                mount_root,
                domain,
                query,
                domains,
                entries,
                hits,
            } => {
                self.memory.update(|m| {
                    if m.bound_boot.as_deref() != Some(key.as_str())
                        || m.list_request_seq != request_seq
                    {
                        return;
                    }
                    // Ignore stale responses if the user changed query or domain in flight.
                    if m.domain != domain || m.query != query {
                        return;
                    }
                    m.mount_root = mount_root;
                    m.loading = false;
                    m.error = None;
                    if query.is_empty() {
                        m.domains = domains;
                    }
                    m.entries = entries;
                    m.hits = hits;
                });
            }
            MemoryUpdate::LoadFailed {
                key,
                request_seq,
                message,
            } => {
                self.memory.update(|m| {
                    if m.bound_boot.as_deref() != Some(key.as_str())
                        || m.list_request_seq != request_seq
                    {
                        return;
                    }
                    m.loading = false;
                    m.hits.clear();
                    m.error = Some(message);
                });
            }
            MemoryUpdate::DocumentLoaded {
                key,
                request_seq,
                document,
            } => {
                self.memory.update(|m| {
                    if m.bound_boot.as_deref() != Some(key.as_str())
                        || m.doc_request_seq != request_seq
                    {
                        return;
                    }
                    m.doc_loading = false;
                    m.doc_error = None;
                    m.selected = Some(document);
                });
            }
            MemoryUpdate::DocumentFailed {
                key,
                request_seq,
                message,
            } => {
                self.memory.update(|m| {
                    if m.bound_boot.as_deref() != Some(key.as_str())
                        || m.doc_request_seq != request_seq
                    {
                        return;
                    }
                    m.doc_loading = false;
                    m.doc_error = Some(message);
                });
            }
        }
    }
}

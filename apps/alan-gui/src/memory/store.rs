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
            m.selected = None;
            m.doc_error = None;
        });
        self.memory_open.set(true);
        self.open_tile(Target::Memory, false);
        self.refresh_memory_ap();
    }

    /// Close the `Memory` Desktop Tile.
    pub fn close_memory(&self) {
        self.memory_open.set(false);
        self.dismiss_target(&Target::Memory);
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

    /// Switch active Memory domain filter and refresh `/mnt/mem` over `aP` on the tile's bound Host.
    pub fn set_memory_domain(&self, domain: String) {
        self.memory.update(|m| {
            m.domain = domain;
        });
        if let Some(key) = self.memory_bound_boot_key() {
            self.refresh_memory_ap_for_boot(key);
        } else {
            self.refresh_memory_ap();
        }
    }

    /// Update the Memory search query and refresh BM25/CJK results over `aP` on the tile's bound Host.
    pub fn set_memory_query(&self, query: String) {
        self.memory.update(|m| {
            m.query = query;
        });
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

    fn refresh_memory_ap_for_boot(&self, key: String) {
        let (domain, query) = self
            .memory
            .with_untracked(|m| (m.domain.clone(), m.query.clone()));
        let mount_domain = self.memory_mount_domain_for_boot(&key);
        self.memory.update(|m| {
            let switched = m.bound_boot.as_deref() != Some(key.as_str());
            m.bound_boot = Some(key.clone());
            m.loading = true;
            m.error = None;
            if switched {
                m.entries.clear();
                m.hits.clear();
                m.selected = None;
                m.doc_error = None;
            }
        });
        self.send(Intent::Memory(MemoryIntent {
            key,
            op: MemoryOp::Refresh {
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
                        .map(|h| h.ap_path.clone())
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
        self.memory.update(|m| {
            m.doc_loading = true;
            m.doc_error = None;
        });
        self.send(Intent::Memory(MemoryIntent {
            key,
            op: MemoryOp::ReadDocument {
                domain,
                relative_path,
                ap_path,
            },
        }));
    }

    /// Apply a worker `MemoryUpdate` on the UI thread (ignoring stale updates from a prior Host).
    pub(crate) fn apply_memory_update(&self, update: MemoryUpdate) {
        match update {
            MemoryUpdate::Loaded {
                key,
                mount_root,
                domain,
                query,
                domains,
                entries,
                hits,
            } => {
                self.memory.update(|m| {
                    if m.bound_boot.as_deref().is_some_and(|b| b != key.as_str()) {
                        return;
                    }
                    // Ignore stale responses if the user changed query or domain in flight.
                    if m.domain != domain || m.query != query {
                        return;
                    }
                    m.bound_boot = Some(key);
                    m.mount_root = mount_root;
                    m.loading = false;
                    m.error = None;
                    m.domains = domains;
                    m.entries = entries;
                    m.hits = hits;
                });
            }
            MemoryUpdate::LoadFailed { key, message } => {
                self.memory.update(|m| {
                    if m.bound_boot.as_deref().is_some_and(|b| b != key.as_str()) {
                        return;
                    }
                    m.bound_boot = Some(key);
                    m.loading = false;
                    m.error = Some(message);
                });
            }
            MemoryUpdate::DocumentLoaded { key, document } => {
                self.memory.update(|m| {
                    if m.bound_boot.as_deref().is_some_and(|b| b != key.as_str()) {
                        return;
                    }
                    m.bound_boot = Some(key);
                    m.doc_loading = false;
                    m.doc_error = None;
                    m.selected = Some(document);
                });
            }
            MemoryUpdate::DocumentFailed { key, message } => {
                self.memory.update(|m| {
                    if m.bound_boot.as_deref().is_some_and(|b| b != key.as_str()) {
                        return;
                    }
                    m.bound_boot = Some(key);
                    m.doc_loading = false;
                    m.doc_error = Some(message);
                });
            }
        }
    }
}

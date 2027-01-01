//! Server-side structural boundary wrapper mounted at `/mnt/term` inside `Personal` Root.
//!
//! Enforces defense-in-depth invariants directly on the Workstation Host regardless of client
//! behavior or transport (local Unix socket or Iroh QUIC):
//! - Bounded companion tree surface (`status`, `selection`, `screen`, and Tier-2-only
//!   `ui/<allowlisted-non-prohibited-app>/{meta.json,snapshot,act,ctl}`);
//! - Structural prohibition of raw primary-Mac shell, ambient `$HOME`, and primary-Mac
//!   credential/password-manager apps;
//! - Instantaneous fail-closed invalidation of previously opened fids on revocation or
//!   idle-timeout expiry with zero async race window.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use alan_ap::{ErrorCode, Fid, FileKind, FileServer, Offset, OpenMode, Qid, Stat};
use async_trait::async_trait;
use tokio::sync::{Mutex, watch};
use tokio::time::Instant;

use crate::desktopfs::valid_app_id;

use super::types::{CompanionRevocationReason, CompanionTier, is_prohibited_companion_app};

/// Validate a path relative to `/mnt/term` against the bounded Owner Companion surface.
///
/// Returns `Ok((is_dir, is_writable))` on admission, or `Err(ErrorCode::NotFound | NoAccess)`
/// when a path falls outside the permitted tier or targets a prohibited shell/credential surface.
pub fn validate_companion_path(
    segments: &[String],
    tier: CompanionTier,
) -> Result<(bool, bool), ErrorCode> {
    match segments {
        [] => Ok((true, false)),
        [single] => match single.as_str() {
            "status" | "selection" | "screen" => Ok((false, false)),
            "ui" => match tier {
                CompanionTier::Tier1ReadOnly => Err(ErrorCode::NotFound),
                CompanionTier::Tier2Interactive => Ok((true, false)),
            },
            _ => Err(ErrorCode::NoAccess),
        },
        [first, app] if first == "ui" => {
            if tier != CompanionTier::Tier2Interactive {
                return Err(ErrorCode::NotFound);
            }
            if !valid_app_id(app) {
                return Err(ErrorCode::NotFound);
            }
            if is_prohibited_companion_app(app, None, app).is_some() {
                return Err(ErrorCode::NoAccess);
            }
            Ok((true, false))
        }
        [first, app, leaf] if first == "ui" => {
            if tier != CompanionTier::Tier2Interactive {
                return Err(ErrorCode::NotFound);
            }
            if !valid_app_id(app) {
                return Err(ErrorCode::NotFound);
            }
            if is_prohibited_companion_app(app, None, app).is_some() {
                return Err(ErrorCode::NoAccess);
            }
            match leaf.as_str() {
                "meta.json" | "snapshot" => Ok((false, false)),
                "act" | "ctl" => Ok((false, true)),
                _ => Err(ErrorCode::NotFound),
            }
        }
        [first, ..] if first == "ui" => Err(ErrorCode::NotFound),
        _ => Err(ErrorCode::NoAccess),
    }
}

struct BoundaryFid {
    path: Vec<String>,
    writable: bool,
    mode: Option<OpenMode>,
}

#[derive(Clone, Copy)]
enum SanitizeDirKind {
    Root,
    UiDir,
    UiAppDir,
}

/// Server-side fail-closed `FileServer` boundary mounted at `/mnt/term` in `Personal` Root.
pub struct CompanionTermBoundary {
    inner: Arc<dyn FileServer>,
    tier: CompanionTier,
    revoked: Arc<AtomicBool>,
    deadline_rx: watch::Receiver<Instant>,
    cancel_tx: watch::Sender<Option<CompanionRevocationReason>>,
    fids: Mutex<HashMap<Fid, BoundaryFid>>,
}

impl CompanionTermBoundary {
    /// Wrap `inner` (an imported reverse `aP` tree) with structural Owner Companion bounds and
    /// atomic revocation/idle-expiry enforcement.
    pub fn new(
        inner: Arc<dyn FileServer>,
        tier: CompanionTier,
        revoked: Arc<AtomicBool>,
        deadline_rx: watch::Receiver<Instant>,
        cancel_tx: watch::Sender<Option<CompanionRevocationReason>>,
    ) -> Self {
        Self {
            inner,
            tier,
            revoked,
            deadline_rx,
            cancel_tx,
            fids: Mutex::new(HashMap::new()),
        }
    }

    fn ensure_active(&self) -> Result<(), ErrorCode> {
        if self.revoked.load(Ordering::Acquire) {
            return Err(ErrorCode::NoAccess);
        }
        let deadline = *self.deadline_rx.borrow();
        if Instant::now() >= deadline {
            if !self.revoked.swap(true, Ordering::AcqRel) {
                let _ = self
                    .cancel_tx
                    .send_replace(Some(CompanionRevocationReason::IdleTimeout));
            }
            return Err(ErrorCode::NoAccess);
        }
        Ok(())
    }

    async fn read_sanitized_dir(
        &self,
        fid: Fid,
        offset: Offset,
        count: u32,
        kind: SanitizeDirKind,
    ) -> Result<Vec<u8>, ErrorCode> {
        let mut raw = Vec::new();
        loop {
            let chunk = self.inner.read(fid, raw.len() as u64, 64 * 1024).await?;
            self.ensure_active()?;
            if chunk.is_empty() {
                break;
            }
            raw.extend_from_slice(&chunk);
            if raw.len() > 256 * 1024 {
                return Err(ErrorCode::Io);
            }
        }
        let text = String::from_utf8_lossy(&raw);
        let mut filtered = Vec::new();
        for line in text.lines() {
            let name = line.trim();
            if name.is_empty() || filtered.iter().any(|existing| existing == name) {
                continue;
            }
            let allowed = match kind {
                SanitizeDirKind::Root => match self.tier {
                    CompanionTier::Tier1ReadOnly => {
                        matches!(name, "status" | "selection" | "screen")
                    }
                    CompanionTier::Tier2Interactive => {
                        matches!(name, "status" | "selection" | "screen" | "ui")
                    }
                },
                SanitizeDirKind::UiDir => {
                    valid_app_id(name) && is_prohibited_companion_app(name, None, name).is_none()
                }
                SanitizeDirKind::UiAppDir => {
                    matches!(name, "meta.json" | "snapshot" | "act" | "ctl")
                }
            };
            if allowed {
                filtered.push(name.to_string());
            }
        }
        let bytes = filtered.join("\n").into_bytes();
        let start = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(bytes.len());
        let end = start.saturating_add(count as usize).min(bytes.len());
        Ok(bytes[start..end].to_vec())
    }
}

#[async_trait]
impl FileServer for CompanionTermBoundary {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        self.ensure_active()?;
        let base_path = {
            let guard = self.fids.lock().await;
            if newfid == Fid::ROOT || guard.contains_key(&newfid) {
                return Err(ErrorCode::BadRequest);
            }
            if fid == Fid::ROOT {
                Vec::new()
            } else {
                guard
                    .get(&fid)
                    .map(|entry| entry.path.clone())
                    .ok_or(ErrorCode::NotFound)?
            }
        };

        let mut next_path = base_path;
        for name in names {
            if name.is_empty() || name == "." || name == ".." || name.contains('/') {
                return Err(ErrorCode::NoAccess);
            }
            next_path.push(name.clone());
            // Validate every intermediate component so disallowed paths are blocked immediately.
            let _ = validate_companion_path(&next_path, self.tier)?;
        }
        let (_, writable) = validate_companion_path(&next_path, self.tier)?;

        let qid = self.inner.walk(fid, newfid, names).await?;
        if let Err(code) = self.ensure_active() {
            let _ = self.inner.discard(newfid).await;
            return Err(code);
        }

        let mut guard = self.fids.lock().await;
        if guard.contains_key(&newfid) {
            drop(guard);
            let _ = self.inner.discard(newfid).await;
            return Err(ErrorCode::BadRequest);
        }
        guard.insert(
            newfid,
            BoundaryFid {
                path: next_path,
                writable,
                mode: None,
            },
        );
        Ok(qid)
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        self.ensure_active()?;
        let writable = if fid == Fid::ROOT {
            false
        } else {
            let guard = self.fids.lock().await;
            let entry = guard.get(&fid).ok_or(ErrorCode::NotFound)?;
            if entry.mode.is_some() {
                return Err(ErrorCode::BadRequest);
            }
            entry.writable
        };
        if mode.is_write() && !writable {
            return Err(ErrorCode::NoAccess);
        }
        let qid = self.inner.open(fid, mode).await?;
        self.ensure_active()?;
        if fid != Fid::ROOT
            && let Some(entry) = self.fids.lock().await.get_mut(&fid)
        {
            entry.mode = Some(mode);
        }
        Ok(qid)
    }

    async fn read(&self, fid: Fid, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        self.ensure_active()?;
        let path = if fid == Fid::ROOT {
            Vec::new()
        } else {
            self.fids
                .lock()
                .await
                .get(&fid)
                .map(|entry| entry.path.clone())
                .ok_or(ErrorCode::NotFound)?
        };
        if path.is_empty() {
            return self
                .read_sanitized_dir(fid, offset, count, SanitizeDirKind::Root)
                .await;
        }
        if path.len() == 1 && path[0] == "ui" {
            return self
                .read_sanitized_dir(fid, offset, count, SanitizeDirKind::UiDir)
                .await;
        }
        if path.len() == 2 && path[0] == "ui" {
            return self
                .read_sanitized_dir(fid, offset, count, SanitizeDirKind::UiAppDir)
                .await;
        }
        let data = self.inner.read(fid, offset, count).await?;
        self.ensure_active()?;
        Ok(data)
    }

    async fn write(&self, fid: Fid, offset: Offset, data: &[u8]) -> Result<u32, ErrorCode> {
        self.ensure_active()?;
        let writable = self
            .fids
            .lock()
            .await
            .get(&fid)
            .map(|entry| entry.writable)
            .ok_or(ErrorCode::NotFound)?;
        if !writable {
            return Err(ErrorCode::NoAccess);
        }
        let written = self.inner.write(fid, offset, data).await?;
        self.ensure_active()?;
        Ok(written)
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        self.ensure_active()?;
        let writable = if fid == Fid::ROOT {
            false
        } else {
            self.fids
                .lock()
                .await
                .get(&fid)
                .map(|entry| entry.writable)
                .ok_or(ErrorCode::NotFound)?
        };
        let mut st = self.inner.stat(fid).await?;
        self.ensure_active()?;
        st.writable &= writable;
        Ok(st)
    }

    async fn create(
        &self,
        _fid: Fid,
        _newfid: Fid,
        _name: &str,
        _kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    async fn remove(&self, _fid: Fid) -> Result<(), ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    async fn discard(&self, fid: Fid) -> Result<(), ErrorCode> {
        if fid == Fid::ROOT {
            return Ok(());
        }
        self.fids
            .lock()
            .await
            .remove(&fid)
            .ok_or(ErrorCode::NotFound)?;
        self.inner.discard(fid).await
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        if fid == Fid::ROOT {
            return Ok(());
        }
        self.fids
            .lock()
            .await
            .remove(&fid)
            .ok_or(ErrorCode::NotFound)?;
        if self.ensure_active().is_err() {
            let _ = self.inner.discard(fid).await;
            return Err(ErrorCode::NoAccess);
        }
        self.inner.clunk(fid).await
    }
}

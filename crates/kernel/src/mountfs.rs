//! `MountFs` — the per-process [`Namespace`] presented as one aP [`FileServer`].
//!
//! A namespace is a path-addressed mount table; aP is a fid-addressed file
//! protocol. `MountFs` bridges the two so a single client (the shell, the agent
//! engine) reaches a whole assembled namespace — `/proc`, `/agent`, `/mnt/llm` —
//! through one transport, instead of holding a separate handle per mounted
//! server and re-implementing longest-prefix resolution itself.
//!
//! Each fid is one of two things:
//! - a **synthetic directory**: a path that is strictly above every mount (e.g.
//!   `/`, `/mnt`). No backing server owns it; `MountFs` renders it and lists its
//!   child mount points.
//! - a **backing node**: a path at or below a mount. The operation is forwarded
//!   to the backing tree through [`Resolved::call`], so the mount's access rights
//!   are enforced (a read-only mount cannot be written) — the namespace boundary
//!   holds exactly as it does for a directly-mounted server.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, RwLock};

use alan_ap::{
    ErrorCode, Fid, FileKind, FileServer, InProcessTransport, Offset, OpenMode, Qid, Request,
    Response, Stat,
};
use async_trait::async_trait;
use tokio::sync::Mutex;

use crate::lease::{ExclusiveLeaseTable, LeaseGuard};
use crate::namespace::{Namespace, Resolved};

mod binding;
#[cfg(test)]
#[path = "mountfs/dispatch_tests.rs"]
mod dispatch_tests;
#[cfg(test)]
#[path = "mountfs/lock_discipline_tests.rs"]
mod lock_discipline_tests;
use binding::PendingBinding;

/// A node reached inside a backing tree: the resolved mount (tree + access), the
/// fid bound in that tree that every forwarded op addresses, and whether the node
/// is a directory (so a listing can be overlaid with mount-point children).
struct Backing {
    resolved: Resolved,
    backing_fid: Fid,
    is_dir: bool,
}

/// What a fid resolves to for a leaf operation, extracted from the fid table so
/// the state lock is released *before* the (possibly blocking) backing call.
enum Target {
    /// A node in a backing tree: its resolved mount, bound fid, whether it is a
    /// directory, and its absolute path (to overlay mount-point children).
    Backing {
        resolved: Resolved,
        backing_fid: Fid,
        is_dir: bool,
        path: Vec<String>,
    },
    /// A synthetic namespace directory at this path.
    Synthetic(Vec<String>),
}

/// What a `MountFs` fid points at.
struct Entry {
    /// The absolute path components this fid names (so a further walk can extend
    /// it).
    path: Vec<String>,
    /// `Some` when the path is at/below a mount; `None` for a synthetic directory.
    backing: Option<Backing>,
    /// Active kernel write lease held by this open fid; released on `clunk`,
    /// `remove`, `discard_all`, or `MountFs` drop.
    lease: Option<LeaseGuard>,
    /// Exclusive ownership of a pending allocation or open. A release
    /// interrupts it and always abandons the private backing handle.
    cancel: Option<tokio::sync::oneshot::Sender<()>>,
    mode: Option<OpenMode>,
}

impl Entry {
    fn owns(&self, private: Fid) -> bool {
        self.cancel.is_some()
            && self
                .backing
                .as_ref()
                .is_some_and(|b| b.backing_fid == private)
    }
}

struct State {
    fids: HashMap<Fid, Entry>,
}

/// The namespace-as-`FileServer`.
pub struct MountFs {
    ns: LiveNamespace,
    leases: Arc<ExclusiveLeaseTable>,
    read_only_prefixes: Vec<Vec<String>>,
    state: Arc<Mutex<State>>,
}

/// Shared, live mount table for a running namespace.
///
/// The handle is host-agnostic: callers provide an already-constructed aP file
/// server transport plus mount access. Existing `MountFs` fids keep their
/// resolved backing server; future walks observe mount-table changes.
#[derive(Clone)]
pub struct LiveNamespace {
    ns: Arc<RwLock<Namespace>>,
    leases: Arc<ExclusiveLeaseTable>,
    generation: Arc<AtomicU32>,
}

impl std::fmt::Debug for LiveNamespace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveNamespace")
            .field("mounts", &self.describe())
            .finish()
    }
}

impl LiveNamespace {
    /// Create a live handle around an assembled namespace.
    pub fn new(ns: Namespace) -> Self {
        let leases = ns.leases();
        Self {
            ns: Arc::new(RwLock::new(ns)),
            leases,
            generation: Arc::new(AtomicU32::new(0)),
        }
    }

    /// Mount a file server at `at`, preserving normal namespace stacking rules.
    pub fn mount(&self, at: &str, tree: InProcessTransport, access: crate::Access) {
        let mut namespace = self.write();
        namespace.mount(at, tree, access);
        self.bump_generation();
    }

    /// Replace every exact mount at `at`, then mount the supplied file server.
    pub fn replace_mount(&self, at: &str, tree: InProcessTransport, access: crate::Access) {
        let mut ns = self.write();
        ns.unmount(at);
        ns.mount(at, tree, access);
        self.bump_generation();
    }

    /// Remove every exact mount at `at`; future walks lose that authority.
    pub fn unmount(&self, at: &str) {
        let mut namespace = self.write();
        namespace.unmount(at);
        self.bump_generation();
    }

    /// Return an inspectable summary of the current mount table.
    pub fn describe(&self) -> Vec<(String, crate::Access)> {
        self.read().describe()
    }

    /// Return a point-in-time namespace snapshot for process spawn inheritance.
    pub fn snapshot(&self) -> Namespace {
        self.read().clone()
    }

    /// Return one namespace snapshot together with the generation that names
    /// exactly that snapshot. Mutations advance the generation while holding
    /// the same lock, so callers never pair new mount state with an old version.
    pub fn snapshot_with_generation(&self) -> (Namespace, u32) {
        let namespace = self.read();
        let generation = self.generation.load(Ordering::Relaxed);
        (namespace.clone(), generation)
    }

    /// Monotonic mount-table version used by qid/cache invalidation.
    ///
    /// Reading through the namespace lock keeps the observed version on one
    /// side of every mount-table mutation and its generation bump.
    pub fn generation(&self) -> u32 {
        let _namespace_guard = self.read();
        self.generation.load(Ordering::Relaxed)
    }

    /// Advance the generation when this handle becomes a Process's live
    /// namespace authority, even when its initial mount table is unchanged.
    pub(crate) fn mark_authority_bound(&self) {
        let _namespace_guard = self.write();
        self.bump_generation();
    }

    fn resolve_candidates(&self, path: &str) -> Vec<Resolved> {
        self.read().resolve_candidates(path)
    }

    pub(crate) fn leases(&self) -> Arc<ExclusiveLeaseTable> {
        Arc::clone(&self.leases)
    }

    fn bump_generation(&self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, Namespace> {
        self.ns
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, Namespace> {
        self.ns
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl MountFs {
    /// Wrap an assembled [`Namespace`] as a single aP file server.
    pub fn new(ns: Namespace) -> Self {
        Self::from_live_namespace(LiveNamespace::new(ns))
    }

    /// Wrap a live namespace mount handle as a single aP file server.
    pub fn from_live_namespace(ns: LiveNamespace) -> Self {
        let leases = ns.leases();
        let mut fids = HashMap::new();
        // The root fid is the namespace root: the synthetic directory at `/`.
        fids.insert(
            Fid::ROOT,
            Entry {
                path: Vec::new(),
                backing: None,
                lease: None,
                mode: None,
                cancel: None,
            },
        );
        Self {
            ns,
            leases,
            read_only_prefixes: Vec::new(),
            state: Arc::new(Mutex::new(State { fids })),
        }
    }

    /// Clamp every mount at or beneath `prefixes` to [`crate::Access::ReadOnly`] in this view.
    ///
    /// Enforcement is live: dynamic mounts, replacements, and unmounts on the underlying
    /// [`LiveNamespace`] take effect immediately, while any path matching one of `prefixes`
    /// has mutating requests rejected with [`ErrorCode::NoAccess`] and `Stat.writable` masked
    /// to `false`.
    pub fn with_read_only_prefixes<I, S>(mut self, prefixes: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.read_only_prefixes = prefixes
            .into_iter()
            .map(|prefix| split_path(prefix.as_ref()))
            .collect();
        self
    }

    fn is_clamped_read_only(&self, normalized_path: &[String]) -> bool {
        self.read_only_prefixes.iter().any(|prefix| {
            normalized_path.len() >= prefix.len()
                && prefix.iter().zip(normalized_path).all(|(a, b)| a == b)
        })
    }

    fn resolve_candidates(&self, path: &[String]) -> Vec<Resolved> {
        let joined = join_path(path);
        let normalized = split_path(&joined);
        let mut candidates = self.ns.resolve_candidates(&joined);
        if self.is_clamped_read_only(&normalized) {
            for candidate in &mut candidates {
                candidate.access = crate::Access::ReadOnly;
            }
        }
        candidates
    }

    /// Return the live namespace handle backing this file server.
    pub fn live_namespace(&self) -> LiveNamespace {
        self.ns.clone()
    }

    /// Tear down this entire view without committing staged documents.
    pub async fn discard_all(&self) {
        let backings = {
            let mut state = self.state.lock().await;
            std::mem::take(&mut state.fids)
                .into_values()
                .filter_map(|entry| {
                    entry
                        .backing
                        .map(|backing| (backing.resolved, backing.backing_fid, entry.lease))
                })
                .collect::<Vec<_>>()
        };
        for (resolved, fid, _lease) in backings {
            let _ = resolved.call(Request::Discard { fid }).await;
        }
    }

    /// The mount prefixes of the namespace, as component vectors.
    fn mount_prefixes(&self) -> Vec<Vec<String>> {
        self.ns
            .describe()
            .into_iter()
            .map(|(path, _)| split_path(&path))
            .collect()
    }

    /// The child mount-point names directly under the synthetic directory `path`,
    /// deduplicated. `path` must be a strict prefix of each contributing mount.
    fn synthetic_children(&self, path: &[String]) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for prefix in self.mount_prefixes() {
            if prefix.len() > path.len() && prefix[..path.len()] == *path {
                let child = prefix[path.len()].clone();
                if !names.contains(&child) {
                    names.push(child);
                }
            }
        }
        names
    }

    /// Whether `path` is a synthetic directory: strictly above at least one mount
    /// (and so not itself at/below a mount).
    fn is_synthetic_dir(&self, path: &[String]) -> bool {
        self.mount_prefixes()
            .iter()
            .any(|prefix| prefix.len() > path.len() && prefix[..path.len()] == *path)
    }

    /// Merge a directory listing across every union contributor at `path` plus the
    /// synthetic mount-point children, deduplicated by name. Each contributor is
    /// read through its own fresh backing fid (walk → open → read → discard); a
    /// contributor that does not resolve the path is skipped. Runs without the
    /// state lock held (it only reads the immutable namespace).
    async fn merged_dir_listing(&self, path: &[String]) -> Result<Vec<u8>, ErrorCode> {
        let mut names: Vec<String> = Vec::new();
        let push = |name: String, names: &mut Vec<String>| {
            if !name.is_empty() && !names.contains(&name) {
                names.push(name);
            }
        };
        for cand in self.resolve_candidates(path) {
            let backing_fid = Fid::fresh();
            // A contributor that simply lacks this path (NotFound) is skipped; any
            // other error (Io/RateLimited/NoAccess) is an operational failure and
            // must surface, not be masked as a partial/empty listing.
            match cand
                .call(Request::Walk {
                    fid: Fid::ROOT,
                    newfid: backing_fid,
                    names: cand.rel.clone(),
                })
                .await
            {
                Ok(Response::Walk { .. }) => {}
                Err(ErrorCode::NotFound) => continue,
                Err(e) => return Err(e),
                Ok(_) => return Err(ErrorCode::Io),
            }
            // Read this contributor's listing, discarding on every path.
            let listing = read_contributor_listing(&cand, backing_fid).await;
            let _ = cand.call(Request::Discard { fid: backing_fid }).await;
            let bytes = match listing {
                Ok(bytes) => bytes,
                Err(ErrorCode::NotFound) => continue,
                Err(e) => return Err(e),
            };
            let text = String::from_utf8_lossy(&bytes);
            for line in text.lines() {
                push(line.to_string(), &mut names);
            }
        }
        for child in self.synthetic_children(path) {
            push(child, &mut names);
        }
        Ok(names.join("\n").into_bytes())
    }

    /// Resolve a fid to its leaf [`Target`] and release the state lock, so a leaf
    /// op forwards to the backing tree **without** holding the namespace lock — a
    /// tail parked on a stream's live edge must not freeze every other operation.
    async fn target(&self, fid: Fid, required: Option<OpenMode>) -> Result<Target, ErrorCode> {
        let state = self.state.lock().await;
        let entry = state.fids.get(&fid).ok_or(ErrorCode::NotFound)?;
        if entry.cancel.is_some() {
            return Err(ErrorCode::BadRequest);
        }
        if let Some(intent) = required
            && fid != Fid::ROOT
        {
            let mode = entry.mode.ok_or(ErrorCode::BadRequest)?;
            if (intent.is_write() && !mode.is_write()) || (intent.is_read() && !mode.is_read()) {
                return Err(ErrorCode::NoAccess);
            }
        }
        Ok(match &entry.backing {
            Some(b) => Target::Backing {
                resolved: b.resolved.clone(),
                backing_fid: b.backing_fid,
                is_dir: b.is_dir,
                path: entry.path.clone(),
            },
            None => Target::Synthetic(entry.path.clone()),
        })
    }
}

#[async_trait]
impl FileServer for MountFs {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        // Resolve the target path under the lock, then RELEASE it before
        // forwarding the walk to the backing tree(s): a backing walk can block
        // (it may itself resolve through another server that is mid-operation),
        // and holding the namespace lock across it would freeze every other
        // operation — the same discipline `target()`/`read`/`open`/`write` use.
        let (cancel, mut cancelled) = tokio::sync::oneshot::channel();
        let (path, candidates, mut pending, mut previous_fid) = {
            let mut state = self.state.lock().await;
            if newfid == Fid::ROOT || state.fids.contains_key(&newfid) {
                return Err(ErrorCode::BadRequest);
            }
            let base = state.fids.get(&fid).ok_or(ErrorCode::NotFound)?;
            if base.cancel.is_some() {
                return Err(ErrorCode::BadRequest);
            }
            // A non-empty walk descends into a child, so the base must be a
            // directory. A backing *file* base is rejected here rather than
            // re-resolving the absolute path (which could otherwise traverse a
            // non-directory into a mounted descendant, e.g. a `/` file `mnt`
            // walking into a `/mnt/llm` mount).
            if !names.is_empty()
                && let Some(b) = &base.backing
                && !b.is_dir
            {
                return Err(ErrorCode::NotDirectory);
            }
            let mut path = base.path.clone();
            path.extend(names.iter().cloned());
            let candidates = self.resolve_candidates(&path);
            let Some(first) = candidates.first() else {
                // Synthetic walks have no backing await; publish under this same lock.
                if !path.is_empty() && !self.is_synthetic_dir(&path) {
                    return Err(ErrorCode::NotFound);
                }
                let qid = synthetic_qid(&path, self.ns.generation());
                state.fids.insert(
                    newfid,
                    Entry {
                        path,
                        backing: None,
                        lease: None,
                        mode: None,
                        cancel: None,
                    },
                );
                return Ok(qid);
            };
            let backing_fid = Fid::fresh();
            // Resolve and reserve atomically: a queued clunk cannot pass between them.
            state.fids.insert(
                newfid,
                Entry {
                    path: path.clone(),
                    backing: Some(Backing {
                        resolved: first.clone(),
                        backing_fid,
                        is_dir: false,
                    }),
                    lease: None,
                    mode: None,
                    cancel: Some(cancel),
                },
            );
            let pending =
                PendingBinding::new(self.state.clone(), newfid, first.clone(), backing_fid);
            (path, candidates, Some(pending), Some(backing_fid))
        };

        // Backing awaits run outside the namespace lock. Union fallback retains
        // the same outer reservation/cancellation signal between contributors.
        for (index, resolved) in candidates.into_iter().enumerate() {
            let backing_fid = if index == 0 {
                previous_fid.ok_or(ErrorCode::Io)?
            } else {
                let backing_fid = Fid::fresh();
                let mut state = self.state.lock().await;
                let Some(entry) = state.fids.get_mut(&newfid).filter(|entry| {
                    entry.cancel.is_some()
                        && entry
                            .backing
                            .as_ref()
                            .is_some_and(|backing| Some(backing.backing_fid) == previous_fid)
                }) else {
                    return Err(ErrorCode::BadRequest);
                };
                entry.backing = Some(Backing {
                    resolved: resolved.clone(),
                    backing_fid,
                    is_dir: false,
                });
                if let Some(prev) = pending.as_mut() {
                    prev.transfer();
                }
                pending = Some(PendingBinding::new(
                    self.state.clone(),
                    newfid,
                    resolved.clone(),
                    backing_fid,
                ));
                previous_fid = Some(backing_fid);
                backing_fid
            };
            let Some(walked) = pending
                .as_ref()
                .ok_or(ErrorCode::Io)?
                .wait(&mut cancelled)
                .await
            else {
                if let Some(owner) = pending.as_mut() {
                    owner.close().await;
                }
                return Err(ErrorCode::BadRequest);
            };
            if let Ok(Response::Walk { qid }) = walked {
                let mut state = self.state.lock().await;
                // Clunk may have removed this pending walk, and another caller
                // may already reuse its outer fid. Never publish a late response.
                if !state
                    .fids
                    .get(&newfid)
                    .is_some_and(|entry| entry.owns(backing_fid))
                {
                    drop(state);
                    if let Some(owner) = pending.as_mut() {
                        owner.close().await;
                    }
                    return Err(ErrorCode::BadRequest);
                }
                debug_assert!(newfid != Fid::ROOT && backing_fid != Fid::ROOT);
                state.fids.insert(
                    newfid,
                    Entry {
                        path,
                        backing: Some(Backing {
                            resolved,
                            backing_fid,
                            is_dir: qid.kind == FileKind::Dir,
                        }),
                        lease: None,
                        mode: None,
                        cancel: None,
                    },
                );
                if let Some(owner) = pending.as_mut() {
                    owner.transfer();
                }
                return Ok(qid);
            }
            if let Some(owner) = pending.as_ref() {
                owner.close_backing().await;
            }
        }

        // No backing tree resolved this path. Fall through to the synthetic check:
        // an intermediate parent of a deeper mount (e.g. `/mnt` for `/mnt/llm`) is a
        // synthetic directory even when a broader mount (like `/`) exists but does
        // not contain that component — so a component-at-a-time walk still reaches
        // the deeper mount.
        if path.is_empty() || self.is_synthetic_dir(&path) {
            let qid = synthetic_qid(&path, self.ns.generation());
            let mut state = self.state.lock().await;
            if let Some(previous) = previous_fid {
                if !state
                    .fids
                    .get(&newfid)
                    .is_some_and(|entry| entry.owns(previous))
                {
                    return Err(ErrorCode::BadRequest);
                }
            } else if state.fids.contains_key(&newfid) {
                return Err(ErrorCode::BadRequest);
            }
            state.fids.insert(
                newfid,
                Entry {
                    path,
                    backing: None,
                    lease: None,
                    mode: None,
                    cancel: None,
                },
            );
            if let Some(pending) = pending.as_mut() {
                pending.transfer();
            }
            return Ok(qid);
        }

        if let Some(mut pending) = pending
            && !pending.close().await
        {
            return Err(ErrorCode::BadRequest);
        }
        Err(ErrorCode::NotFound)
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        let (cancel, mut cancelled) = tokio::sync::oneshot::channel();
        let (resolved, private, mut owner) = {
            let mut state = self.state.lock().await;
            let entry = state.fids.get_mut(&fid).ok_or(ErrorCode::NotFound)?;
            if entry.cancel.is_some() {
                return Err(ErrorCode::BadRequest);
            }
            let Some(b) = entry.backing.as_ref() else {
                if mode.is_write() {
                    return Err(ErrorCode::NoAccess);
                }
                if fid != Fid::ROOT && entry.mode.is_some() {
                    return Err(ErrorCode::BadRequest);
                }
                entry.mode = Some(mode);
                return Ok(synthetic_qid(&entry.path, self.ns.generation()));
            };
            if !b.resolved.access.allows(mode) {
                return Err(ErrorCode::NoAccess);
            }
            let lease = self
                .leases
                .acquire(&b.resolved.canonical_target_path(), mode)?;
            if entry.mode.is_some() {
                return Err(ErrorCode::BadRequest);
            }
            entry.cancel = Some(cancel);
            entry.lease = lease;
            let owner =
                PendingBinding::new(self.state.clone(), fid, b.resolved.clone(), b.backing_fid);
            (b.resolved.clone(), b.backing_fid, owner)
        };
        let result = tokio::select! {
            biased;
            _ = &mut cancelled => return Err(ErrorCode::BadRequest),
            result = resolved.call(Request::Open { fid: private, mode }) => result,
        };
        let mut state = self.state.lock().await;
        let entry = state
            .fids
            .get_mut(&fid)
            .filter(|e| e.owns(private))
            .ok_or(ErrorCode::BadRequest)?;
        entry.cancel = None;
        owner.transfer();
        if let Ok(Response::Open { qid }) = result {
            entry.mode = Some(mode);
            Ok(qid)
        } else {
            entry.lease = None;
            Err(result.err().unwrap_or(ErrorCode::Io))
        }
    }

    async fn read(&self, fid: Fid, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        match self.target(fid, Some(OpenMode::Read)).await? {
            // Forward with the state lock released: a stream read may block at the
            // live edge, and holding the namespace lock across it would freeze every
            // other operation (a tail would deadlock concurrent input).
            Target::Backing {
                resolved,
                backing_fid,
                is_dir,
                path,
            } => {
                // A directory listing must merge every contributor at this prefix
                // (a union mount such as `/bin`) plus the synthetic mount-point
                // children (deeper mounts under a broad mount), so neither a union
                // sibling nor a nested mount is hidden. A single non-union directory
                // with no mounted descendants, and every file, is forwarded
                // byte-for-byte.
                if is_dir {
                    let is_union = self.ns.resolve_candidates(&join_path(&path)).len() > 1;
                    if is_union || !self.synthetic_children(&path).is_empty() {
                        return Ok(slice(self.merged_dir_listing(&path).await?, offset, count));
                    }
                }
                match resolved
                    .call(Request::Read {
                        fid: backing_fid,
                        offset,
                        count,
                    })
                    .await?
                {
                    Response::Read { data } => Ok(data),
                    _ => Err(ErrorCode::Io),
                }
            }
            Target::Synthetic(path) => {
                let listing = self.synthetic_children(&path).join("\n").into_bytes();
                Ok(slice(listing, offset, count))
            }
        }
    }

    async fn write(&self, fid: Fid, offset: Offset, data: &[u8]) -> Result<u32, ErrorCode> {
        match self.target(fid, Some(OpenMode::Write)).await? {
            Target::Backing {
                resolved,
                backing_fid,
                ..
            } => {
                match resolved
                    .call(Request::Write {
                        fid: backing_fid,
                        offset,
                        data: data.to_vec(),
                    })
                    .await?
                {
                    Response::Write { count } => Ok(count),
                    _ => Err(ErrorCode::Io),
                }
            }
            // A synthetic directory is not writable.
            Target::Synthetic(_) => Err(ErrorCode::IsDirectory),
        }
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        match self.target(fid, None).await? {
            Target::Backing {
                resolved,
                backing_fid,
                ..
            } => match resolved.call(Request::Stat { fid: backing_fid }).await? {
                Response::Stat { stat } => Ok(stat),
                _ => Err(ErrorCode::Io),
            },
            Target::Synthetic(path) => {
                let length = self.synthetic_children(&path).join("\n").len() as u64;
                Ok(Stat {
                    name: String::new(),
                    qid: synthetic_qid(&path, self.ns.generation()),
                    length,
                    executable: false,
                    writable: false,
                })
            }
        }
    }

    async fn create(
        &self,
        fid: Fid,
        newfid: Fid,
        name: &str,
        kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        let private = Fid::fresh();
        let (cancel, mut cancelled) = tokio::sync::oneshot::channel();
        let (resolved, backing_fid, mut owner) = {
            let mut state = self.state.lock().await;
            if newfid == Fid::ROOT || state.fids.contains_key(&newfid) {
                return Err(ErrorCode::BadRequest);
            }
            let entry = state.fids.get(&fid).ok_or(ErrorCode::NotFound)?;
            if entry.cancel.is_some() {
                return Err(ErrorCode::BadRequest);
            }
            let Some(backing) = &entry.backing else {
                return Err(ErrorCode::Unsupported);
            };
            if !backing.is_dir {
                return Err(ErrorCode::NotDirectory);
            }
            let resolved = backing.resolved.clone();
            let backing_fid = backing.backing_fid;
            let mut path = entry.path.clone();
            path.push(name.to_string());
            if self.is_clamped_read_only(&split_path(&join_path(&path))) {
                return Err(ErrorCode::NoAccess);
            }
            let child = resolved.with_child(name);
            let owner = PendingBinding::new(self.state.clone(), newfid, child.clone(), private);
            state.fids.insert(
                newfid,
                Entry {
                    path,
                    backing: Some(Backing {
                        resolved: child,
                        backing_fid: private,
                        is_dir: false,
                    }),
                    lease: None,
                    mode: None,
                    cancel: Some(cancel),
                },
            );
            (resolved, backing_fid, owner)
        };
        let create = tokio::select! {
            biased;
            _ = &mut cancelled => return Err(ErrorCode::BadRequest),
            result = resolved.call(Request::Create {
                fid: backing_fid, newfid: private, name: name.to_owned(), kind,
            }) => result,
        };
        let qid = match create {
            Ok(Response::Create { qid }) => qid,
            other => {
                owner.close().await;
                return Err(other.err().unwrap_or(ErrorCode::Io));
            }
        };
        let mut state = self.state.lock().await;
        let entry = state
            .fids
            .get_mut(&newfid)
            .filter(|e| e.owns(private))
            .ok_or(ErrorCode::BadRequest)?;
        entry.backing.as_mut().ok_or(ErrorCode::Io)?.is_dir = qid.kind == FileKind::Dir;
        entry.cancel = None;
        owner.transfer();
        Ok(qid)
    }

    async fn remove(&self, fid: Fid) -> Result<(), ErrorCode> {
        if fid == Fid::ROOT {
            // The root is the pre-bound namespace anchor: never unbind it, or every
            // later walk/open on this handle would fail with NotFound.
            return Err(ErrorCode::Unsupported);
        }
        // Drop the entry under the lock, then forward without it held.
        let (backing, _lease) = {
            let mut state = self.state.lock().await;
            let entry = state.fids.get(&fid).ok_or(ErrorCode::NotFound)?;
            if entry.cancel.is_some() {
                return Err(ErrorCode::BadRequest);
            }
            let entry = state.fids.remove(&fid).ok_or(ErrorCode::NotFound)?;
            debug_assert!(state.fids.contains_key(&Fid::ROOT));
            (entry.backing, entry.lease)
        };
        let b = backing.ok_or(ErrorCode::Unsupported)?;
        // Remove consumes this view. On failure or cancellation the owner must
        // abandon the backing document, never clunk or retry the mutation.
        let mut owner =
            PendingBinding::new(self.state.clone(), fid, b.resolved.clone(), b.backing_fid);
        match b
            .resolved
            .call(Request::Remove { fid: b.backing_fid })
            .await
        {
            Ok(Response::Remove) => {
                owner.transfer();
                Ok(())
            }
            result => {
                owner.close().await;
                Err(result.err().unwrap_or(ErrorCode::Io))
            }
        }
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.release(fid, true).await
    }

    async fn discard(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.release(fid, false).await
    }
}

impl MountFs {
    async fn release(&self, fid: Fid, commit: bool) -> Result<(), ErrorCode> {
        if fid == Fid::ROOT {
            // The root is the pre-bound namespace anchor: never released.
            return Ok(());
        }
        // Transfer ownership under the lock, then release without holding it.
        let (backing, _lease, pending) = {
            let mut state = self.state.lock().await;
            let Some(entry) = state.fids.remove(&fid) else {
                return Err(ErrorCode::NotFound);
            };
            debug_assert!(state.fids.contains_key(&Fid::ROOT));
            let pending = entry.cancel.is_some();
            if let Some(cancel) = entry.cancel {
                let _ = cancel.send(());
            }
            (entry.backing, entry.lease, pending)
        };
        if let Some(b) = backing {
            // Never commit an unpublished reservation. Keep the lease until
            // the owner acknowledges the selected terminal operation.
            let commit = commit && !pending;
            let fid = b.backing_fid;
            let request = if commit {
                Request::Clunk { fid }
            } else {
                Request::Discard { fid }
            };
            return match b.resolved.call(request).await {
                Ok(Response::Clunk) if commit => Ok(()),
                Ok(Response::Discard) if !commit => Ok(()),
                // Cancellation cleanup may have already released the unpublished
                // walk fid. Completed/commit-on-clunk descriptors keep all errors.
                Err(ErrorCode::NotFound) if pending => Ok(()),
                Err(error) => Err(error),
                _ => Err(ErrorCode::Io),
            };
        }
        Ok(())
    }
}

/// Open an already-walked contributor directory fid for read and return its full
/// listing, propagating the open/read error (the caller discards the fid).
async fn read_contributor_listing(resolved: &Resolved, fid: Fid) -> Result<Vec<u8>, ErrorCode> {
    match resolved
        .call(Request::Open {
            fid,
            mode: OpenMode::Read,
        })
        .await?
    {
        Response::Open { .. } => {}
        _ => return Err(ErrorCode::Io),
    }
    read_all(resolved, fid).await
}

/// Read a backing node's full contents by looping until a read returns empty
/// (used to get a whole directory listing before overlaying mount points).
async fn read_all(resolved: &Resolved, fid: Fid) -> Result<Vec<u8>, ErrorCode> {
    let mut out = Vec::new();
    loop {
        let chunk = match resolved
            .call(Request::Read {
                fid,
                offset: out.len() as u64,
                count: 4096,
            })
            .await?
        {
            Response::Read { data } => data,
            _ => return Err(ErrorCode::Io),
        };
        if chunk.is_empty() {
            break;
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Split an absolute path into its non-empty components. `/` → `[]`.
fn split_path(path: &str) -> Vec<String> {
    path.split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Join components back into an absolute path (`[]` → `/`).
fn join_path(components: &[String]) -> String {
    if components.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", components.join("/"))
    }
}

/// A stable directory qid for a synthetic namespace path, keyed by the path so
/// distinct synthetic directories never share a qid.
fn synthetic_qid(path: &[String], version: u32) -> Qid {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    "synthetic".hash(&mut h);
    path.hash(&mut h);
    Qid {
        kind: FileKind::Dir,
        version,
        path: h.finish(),
    }
}

fn slice(bytes: Vec<u8>, offset: Offset, count: u32) -> Vec<u8> {
    let start = (offset as usize).min(bytes.len());
    let end = bytes.len().min(start + count as usize);
    bytes[start..end].to_vec()
}

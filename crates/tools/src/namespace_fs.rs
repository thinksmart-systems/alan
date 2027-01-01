//! Shared aP namespace filesystem helper for builtin file and exploration tools.
//!
//! Authorization is owned strictly by the Process's Kernel namespace view and its
//! mounted `FileServer`s — this module contains no hardcoded path allowlists.
//! Every operation inspects `Qid`/`Stat` before calling `Open` so `FileKind::Stream`
//! and `FileKind::Clone` nodes are never opened, blocked on, or allocated.

#[cfg(feature = "codemode")]
mod budget;
mod walk;
pub(crate) use walk::{NamespaceWalkEntry, NamespaceWalkVisitor, WalkControl, WalkFuture};

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

#[cfg(feature = "codemode")]
use budget::ReadBudgetReservation;
#[cfg(feature = "codemode")]
pub(crate) use budget::{
    NamespaceReadBudget, NamespaceReadBudgetExceeded, NamespaceReadSliceError,
};

use alan_agent_engine::tools::ToolContext;
use alan_agent_engine::tools::alan_ap::{
    ErrorCode, Fid, FileKind, InProcessTransport, OpenMode, Qid, Request, Response, Stat,
};
use anyhow::{Context, Result, anyhow, bail};

const IO_CHUNK_BYTES: usize = 64 * 1024;
const MAX_GITIGNORE_BYTES: usize = 64 * 1024;
pub(crate) const MAX_NAMESPACE_READ_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const MAX_NAMESPACE_GREP_FILE_BYTES: usize = 2 * 1024 * 1024;
const MAX_NAMESPACE_DIR_LISTING_BYTES: usize = 1024 * 1024;
const MAX_NAMESPACE_DIR_ENTRIES: usize = 10_000;
pub(crate) const MAX_NAMESPACE_WALK_DEPTH: usize = 32;
pub(crate) const MAX_NAMESPACE_WALK_ENTRIES: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NamespaceDirEntry {
    pub name: String,
    pub kind: &'static str,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NamespaceWalkFile {
    pub path: String,
    pub size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadStage {
    Walk,
    Stat,
    Open,
    Read,
}

enum ReadCoreError {
    Protocol(ReadStage, ErrorCode),
    SpecialFile(FileKind),
    TooLarge {
        actual: Option<u64>,
        limit: usize,
    },
    #[cfg(feature = "codemode")]
    BudgetExceeded {
        limit: usize,
    },
}

enum ReadBoundedError {
    Protocol(ErrorCode),
    TooLarge,
    #[cfg(feature = "codemode")]
    BudgetExceeded {
        limit: usize,
    },
}

/// Normalize a raw path (or default cwd when `raw` is `None`) against `namespace_cwd`
/// into a canonical absolute alan9 namespace path, rejecting `..` escapes past root.
pub(crate) fn resolve_namespace_path(namespace_cwd: &Path, raw: Option<&str>) -> Result<String> {
    let joined = match raw {
        Some("") => bail!("Path must not be empty"),
        Some(raw) => {
            if raw.contains(['\0', '\n', '\r']) {
                bail!("Namespace path contains invalid control characters");
            }
            let path = Path::new(raw);
            if path.is_absolute() {
                PathBuf::from(path)
            } else {
                namespace_cwd.join(path)
            }
        }
        None => namespace_cwd.to_path_buf(),
    };

    if !joined.is_absolute() {
        bail!(
            "Process working directory '{}' is not an absolute namespace path",
            namespace_cwd.display()
        );
    }

    let mut components = Vec::new();
    for component in joined.components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::Prefix(_) => bail!("Namespace path must not contain a host prefix"),
            Component::ParentDir => {
                if components.pop().is_none() {
                    bail!("Namespace path escapes root");
                }
            }
            Component::Normal(part) => {
                let segment = part
                    .to_str()
                    .context("Namespace path must be valid UTF-8")?;
                components.push(segment.to_string());
            }
        }
    }

    Ok(join_components(&components))
}

/// Whether the Process cwd is inside an open project grant.
#[cfg(feature = "codemode")]
pub(crate) fn is_project_grant(cwd: &Path) -> bool {
    cwd.starts_with("/mnt/grants") && cwd.components().count() >= 4
}

/// Resolve a project-relative source path and require it to stay inside the grant.
#[cfg(feature = "codemode")]
pub(crate) fn project_source_path(cwd: &Path, file: &str) -> Result<String> {
    let path = resolve_namespace_path(cwd, Some(file))?;
    anyhow::ensure!(
        Path::new(&path).starts_with(cwd),
        "Source outside the current project"
    );
    Ok(path)
}

#[derive(Clone)]
pub(crate) struct NamespaceFs {
    transport: InProcessTransport,
    observer: Option<ToolContext>,
    #[cfg(feature = "codemode")]
    read_budget: Option<NamespaceReadBudget>,
}

impl NamespaceFs {
    pub(crate) fn new(transport: InProcessTransport) -> Self {
        Self {
            transport,
            observer: None,
            #[cfg(feature = "codemode")]
            read_budget: None,
        }
    }

    pub(crate) fn with_observer(transport: InProcessTransport, observer: ToolContext) -> Self {
        Self {
            transport,
            observer: Some(observer),
            #[cfg(feature = "codemode")]
            read_budget: None,
        }
    }

    #[cfg(feature = "codemode")]
    pub(crate) fn with_read_budget(mut self, read_budget: NamespaceReadBudget) -> Self {
        self.read_budget = Some(read_budget);
        self
    }

    fn observe_read(&self, path: &str) {
        if let Some(observer) = &self.observer {
            observer.record_observed_read_path(path);
        }
    }

    /// Inspect a namespace path without opening it.
    pub(crate) async fn stat(&self, path: &str) -> Result<Stat> {
        let stat = self
            .stat_raw(path)
            .await
            .map_err(|err| anyhow!("Failed to stat '{path}': {err}"))?;
        self.observe_read(path);
        Ok(stat)
    }

    /// Inspect a namespace path without opening it, preserving the typed `ErrorCode`.
    #[cfg(feature = "codemode")]
    pub(crate) async fn stat_code(&self, path: &str) -> std::result::Result<Stat, ErrorCode> {
        let stat = self.stat_raw(path).await?;
        self.observe_read(path);
        Ok(stat)
    }

    async fn read_regular_file_core(
        &self,
        path: &str,
        offset: u64,
        max_bytes: usize,
        reject_if_exceeds: bool,
    ) -> std::result::Result<Vec<u8>, ReadCoreError> {
        let (fid, qid) = self
            .walk_to(path)
            .await
            .map_err(|err| ReadCoreError::Protocol(ReadStage::Walk, err))?;
        if qid.kind != FileKind::File {
            self.clunk_quietly(fid).await;
            return Err(ReadCoreError::SpecialFile(qid.kind));
        }
        let stat = match self.stat_fid(fid).await {
            Ok(stat) => stat,
            Err(err) => {
                self.clunk_quietly(fid).await;
                return Err(ReadCoreError::Protocol(ReadStage::Stat, err));
            }
        };
        self.read_regular_file_from_stat(path, fid, &stat, offset, max_bytes, reject_if_exceeds)
            .await
    }

    async fn read_regular_file_from_stat(
        &self,
        path: &str,
        fid: Fid,
        stat: &Stat,
        offset: u64,
        max_bytes: usize,
        reject_if_exceeds: bool,
    ) -> std::result::Result<Vec<u8>, ReadCoreError> {
        if stat.qid.kind != FileKind::File {
            self.clunk_quietly(fid).await;
            return Err(ReadCoreError::SpecialFile(stat.qid.kind));
        }
        if reject_if_exceeds && stat.length.saturating_sub(offset) > max_bytes as u64 {
            self.clunk_quietly(fid).await;
            return Err(ReadCoreError::TooLarge {
                actual: Some(stat.length),
                limit: max_bytes,
            });
        }
        let expected_file_bytes = stat.length.saturating_sub(offset);
        #[cfg(feature = "codemode")]
        let mut reservation = if let Some(budget) = &self.read_budget {
            let expected_read = usize::try_from(expected_file_bytes)
                .unwrap_or(usize::MAX)
                .min(max_bytes);
            let Some(res) = budget.reserve_exact(expected_read) else {
                self.clunk_quietly(fid).await;
                return Err(ReadCoreError::BudgetExceeded {
                    limit: budget.limit(),
                });
            };
            Some(res)
        } else {
            None
        };
        if let Err(err) = self.open_fid(fid, OpenMode::Read).await {
            self.clunk_quietly(fid).await;
            return Err(ReadCoreError::Protocol(ReadStage::Open, err));
        }
        #[cfg(feature = "codemode")]
        let read_res = self
            .read_slice_opened(
                fid,
                offset,
                max_bytes,
                reject_if_exceeds,
                expected_file_bytes,
                reservation.as_mut(),
            )
            .await;
        #[cfg(not(feature = "codemode"))]
        let read_res = {
            let _ = expected_file_bytes;
            self.read_slice_opened(fid, offset, max_bytes, reject_if_exceeds)
                .await
        };
        self.clunk_quietly(fid).await;
        match read_res {
            Ok(bytes) => {
                self.observe_read(path);
                Ok(bytes)
            }
            Err(ReadBoundedError::TooLarge) => Err(ReadCoreError::TooLarge {
                actual: None,
                limit: max_bytes,
            }),
            #[cfg(feature = "codemode")]
            Err(ReadBoundedError::BudgetExceeded { limit }) => {
                Err(ReadCoreError::BudgetExceeded { limit })
            }
            Err(ReadBoundedError::Protocol(err)) => {
                Err(ReadCoreError::Protocol(ReadStage::Read, err))
            }
        }
    }

    /// Read a byte slice of a regular file (`FileKind::File`) starting at `offset`.
    /// Never opens directories, streams, or clone control files.
    #[cfg(feature = "codemode")]
    pub(crate) async fn read_file_slice(
        &self,
        path: &str,
        offset: u64,
        max_bytes: usize,
        reject_if_exceeds: bool,
    ) -> std::result::Result<Vec<u8>, NamespaceReadSliceError> {
        self.read_regular_file_core(path, offset, max_bytes, reject_if_exceeds)
            .await
            .map_err(|err| match err {
                ReadCoreError::Protocol(_, code) => NamespaceReadSliceError::Protocol(code),
                ReadCoreError::SpecialFile(kind) => NamespaceReadSliceError::SpecialFile(kind),
                ReadCoreError::TooLarge { limit, .. } => {
                    NamespaceReadSliceError::TooLarge { limit }
                }
                ReadCoreError::BudgetExceeded { limit } => {
                    NamespaceReadSliceError::BudgetExceeded { limit }
                }
            })
    }

    /// Read a regular file (`FileKind::File`) up to `max_bytes`.
    /// Never opens directories, streams, or clone files.
    pub(crate) async fn read_file_bytes(&self, path: &str, max_bytes: usize) -> Result<Vec<u8>> {
        self.read_regular_file_core(path, 0, max_bytes, true)
            .await
            .map_err(|err| map_read_core_error(path, err))
    }

    /// Read a regular file using a fid and stat already obtained by a namespace walk.
    pub(crate) async fn read_file_bytes_from_stat(
        &self,
        path: &str,
        fid: Fid,
        stat: &Stat,
        max_bytes: usize,
    ) -> Result<Vec<u8>> {
        self.read_regular_file_from_stat(path, fid, stat, 0, max_bytes, true)
            .await
            .map_err(|err| map_read_core_error(path, err))
    }

    /// List immediate entries of a directory (`FileKind::Dir`) with types and sizes.
    /// Returns `(entries, truncated)` where `truncated` is `true` if the directory
    /// contained more unique entries than `MAX_NAMESPACE_DIR_ENTRIES`.
    pub(crate) async fn list_dir_entries(
        &self,
        path: &str,
    ) -> Result<(Vec<NamespaceDirEntry>, bool)> {
        self.list_dir_entries_limited(path, MAX_NAMESPACE_DIR_ENTRIES)
            .await
    }

    /// List immediate entries of a directory (`FileKind::Dir`) with typed protocol errors.
    #[cfg(feature = "codemode")]
    pub(crate) async fn list_dir_entries_code(
        &self,
        path: &str,
    ) -> std::result::Result<(Vec<NamespaceDirEntry>, bool), ErrorCode> {
        self.list_dir_entries_limited_code(path, MAX_NAMESPACE_DIR_ENTRIES)
            .await
    }

    async fn list_dir_entries_limited(
        &self,
        path: &str,
        max_dir_entries: usize,
    ) -> Result<(Vec<NamespaceDirEntry>, bool)> {
        self.list_dir_entries_limited_code(path, max_dir_entries)
            .await
            .map_err(|err| anyhow!("Failed to list directory '{path}': {err}"))
    }

    async fn list_dir_entries_limited_code(
        &self,
        path: &str,
        max_dir_entries: usize,
    ) -> std::result::Result<(Vec<NamespaceDirEntry>, bool), ErrorCode> {
        let (names, truncated) = self.read_dir_names_limited(path, max_dir_entries).await?;
        let mut entries = Vec::with_capacity(names.len());
        for name in names {
            let child_path = join_child(path, &name);
            match self.stat_raw(&child_path).await {
                Ok(stat) => {
                    entries.push(NamespaceDirEntry {
                        name,
                        kind: file_kind_label(stat.qid.kind),
                        size: stat.length,
                    });
                }
                Err(ErrorCode::NotFound | ErrorCode::NoAccess) => {
                    // Entry vanished (e.g. exited /proc pid) or is an inaccessible symlink.
                }
                Err(err) => {
                    return Err(err);
                }
            }
        }
        entries.sort_by(|a, b| {
            let a_is_dir = a.kind == "directory";
            let b_is_dir = b.kind == "directory";
            match (a_is_dir, b_is_dir) {
                (true, false) => std::cmp::Ordering::Less,
                (false, true) => std::cmp::Ordering::Greater,
                _ => a.name.cmp(&b.name),
            }
        });
        Ok((entries, truncated))
    }

    /// Create or overwrite a regular file over aP, creating missing parent directories.
    /// Never opens directories, streams, or clone files; enforces Kernel/FileServer access.
    pub(crate) async fn write_file(&self, path: &str, data: &[u8]) -> Result<()> {
        let components = split_path(path);
        let Some((file_name, parent_components)) = components.split_last() else {
            bail!("Cannot write to directory '/'");
        };

        // Fast path: overwrite an existing regular file (truncating via OpenMode::Write).
        match self.walk_to(path).await {
            Ok((fid, qid)) => {
                if let Err(err) = ensure_regular_file(path, qid.kind) {
                    self.clunk_quietly(fid).await;
                    return Err(err);
                }
                let stat = match self.stat_fid(fid).await {
                    Ok(stat) => stat,
                    Err(err) => {
                        self.clunk_quietly(fid).await;
                        return Err(anyhow!("Failed to stat '{path}': {err}"));
                    }
                };
                if let Err(err) = ensure_regular_file(path, stat.qid.kind) {
                    self.clunk_quietly(fid).await;
                    return Err(err);
                }
                return self.open_write_and_commit(fid, path, data).await;
            }
            Err(ErrorCode::NotFound) => {}
            Err(err) => {
                return Err(anyhow!("Failed to open '{path}' for write: {err}"));
            }
        }

        // File does not yet exist: ensure parent directories exist, then create and write.
        self.ensure_dir_chain(parent_components).await?;

        let parent_path = join_components(parent_components);
        let (parent_fid, parent_qid) = self
            .walk_to(&parent_path)
            .await
            .map_err(|err| anyhow!("Failed to walk parent directory '{parent_path}': {err}"))?;
        if parent_qid.kind != FileKind::Dir {
            self.clunk_quietly(parent_fid).await;
            bail!("Parent path '{parent_path}' is not a directory");
        }

        let file_fid = alloc_fid();
        let create_res = self
            .transport
            .call(Request::Create {
                fid: parent_fid,
                newfid: file_fid,
                name: file_name.clone(),
                kind: FileKind::File,
            })
            .await;
        self.clunk_quietly(parent_fid).await;

        match create_res {
            Ok(Response::Create { .. }) => self.open_write_and_commit(file_fid, path, data).await,
            Ok(_) => {
                self.clunk_quietly(file_fid).await;
                bail!("Unexpected create response for '{path}'")
            }
            Err(err) => Err(anyhow!("Failed to create '{path}': {err}")),
        }
    }

    async fn ensure_dir_chain(&self, parent_components: &[String]) -> Result<()> {
        for len in 1..=parent_components.len() {
            let prefix = &parent_components[..len];
            let dir_path = join_components(prefix);
            match self.walk_to(&dir_path).await {
                Ok((fid, qid)) => {
                    self.clunk_quietly(fid).await;
                    if qid.kind != FileKind::Dir {
                        bail!("Parent path '{dir_path}' is not a directory");
                    }
                }
                Err(ErrorCode::NotFound) => {
                    let parent_path = join_components(&prefix[..len - 1]);
                    let (parent_fid, parent_qid) =
                        self.walk_to(&parent_path).await.map_err(|err| {
                            anyhow!("Failed to walk parent directory '{parent_path}': {err}")
                        })?;
                    if parent_qid.kind != FileKind::Dir {
                        self.clunk_quietly(parent_fid).await;
                        bail!("Parent path '{parent_path}' is not a directory");
                    }
                    let new_fid = alloc_fid();
                    let create_res = self
                        .transport
                        .call(Request::Create {
                            fid: parent_fid,
                            newfid: new_fid,
                            name: prefix[len - 1].clone(),
                            kind: FileKind::Dir,
                        })
                        .await;
                    self.clunk_quietly(parent_fid).await;
                    match create_res {
                        Ok(Response::Create { .. }) => {
                            self.clunk_quietly(new_fid).await;
                        }
                        Ok(_) => {
                            self.clunk_quietly(new_fid).await;
                            bail!("Unexpected create response for directory '{dir_path}'");
                        }
                        Err(ErrorCode::BadRequest) => {
                            // Re-check in case a concurrent writer created the directory.
                            match self.walk_to(&dir_path).await {
                                Ok((fid, qid)) if qid.kind == FileKind::Dir => {
                                    self.clunk_quietly(fid).await;
                                }
                                Ok((fid, _)) => {
                                    self.clunk_quietly(fid).await;
                                    bail!("Parent path '{dir_path}' is not a directory");
                                }
                                Err(_) => {
                                    bail!(
                                        "Failed to create directory '{dir_path}': {}",
                                        ErrorCode::BadRequest
                                    );
                                }
                            }
                        }
                        Err(err) => {
                            return Err(anyhow!("Failed to create directory '{dir_path}': {err}"));
                        }
                    }
                }
                Err(err) => {
                    return Err(anyhow!("Failed to walk directory '{dir_path}': {err}"));
                }
            }
        }
        Ok(())
    }

    async fn open_write_and_commit(&self, fid: Fid, path: &str, data: &[u8]) -> Result<()> {
        let write_res = async {
            self.open_fid(fid, OpenMode::Write)
                .await
                .map_err(|err| anyhow!("Failed to open '{path}' for write: {err}"))?;
            self.write_all_opened(fid, data)
                .await
                .with_context(|| format!("Failed to write '{path}'"))
        }
        .await;

        match write_res {
            Ok(()) => self
                .clunk(fid)
                .await
                .map_err(|err| anyhow!("Failed to commit write to '{path}': {err}")),
            Err(err) => {
                self.clunk_quietly(fid).await;
                Err(err)
            }
        }
    }

    async fn write_all_opened(&self, fid: Fid, data: &[u8]) -> Result<()> {
        if data.is_empty() {
            match self
                .transport
                .call(Request::Write {
                    fid,
                    offset: 0,
                    data: Vec::new(),
                })
                .await
                .map_err(|err| anyhow!("{err}"))?
            {
                Response::Write { .. } => return Ok(()),
                _ => bail!("Unexpected write response"),
            }
        }

        let mut offset = 0u64;
        let mut remaining = data;
        while !remaining.is_empty() {
            let chunk_len = remaining.len().min(u32::MAX as usize);
            let accepted = match self
                .transport
                .call(Request::Write {
                    fid,
                    offset,
                    data: remaining[..chunk_len].to_vec(),
                })
                .await
                .map_err(|err| anyhow!("{err}"))?
            {
                Response::Write { count } => count as usize,
                _ => bail!("Unexpected write response"),
            };
            if accepted == 0 || accepted > chunk_len {
                bail!("Invalid write byte count from file server");
            }
            offset += accepted as u64;
            remaining = &remaining[accepted..];
        }
        Ok(())
    }

    async fn open_directory(&self, path: &str) -> std::result::Result<Fid, ErrorCode> {
        let (fid, qid) = self.walk_to(path).await?;
        if qid.kind != FileKind::Dir {
            self.clunk_quietly(fid).await;
            return Err(ErrorCode::NotDirectory);
        }
        let stat = match self.stat_fid(fid).await {
            Ok(stat) => stat,
            Err(err) => {
                self.clunk_quietly(fid).await;
                return Err(err);
            }
        };
        if stat.qid.kind != FileKind::Dir {
            self.clunk_quietly(fid).await;
            return Err(ErrorCode::NotDirectory);
        }
        if let Err(err) = self.open_fid(fid, OpenMode::Read).await {
            self.clunk_quietly(fid).await;
            return Err(err);
        }
        Ok(fid)
    }

    /// Check one read through the same directory-only path as a listing.
    /// Do not stat children or retain names, even for a very large directory.
    pub(crate) async fn check_directory(&self, path: &str) -> Result<()> {
        let fid = self
            .open_directory(path)
            .await
            .map_err(|err| anyhow!("Cannot open directory '{path}': {err}"))?;
        let result = self.read_at(fid, 0, 1).await;
        self.clunk_quietly(fid).await;
        result
            .map(|_| ())
            .map_err(|err| anyhow!("Cannot read directory '{path}': {err}"))
    }

    async fn read_dir_names_limited(
        &self,
        path: &str,
        max_entries: usize,
    ) -> std::result::Result<(Vec<String>, bool), ErrorCode> {
        let fid = self.open_directory(path).await?;
        let read_res = self
            .read_bounded_opened(fid, MAX_NAMESPACE_DIR_LISTING_BYTES)
            .await;
        self.clunk_quietly(fid).await;
        let bytes = match read_res {
            Ok(bytes) => bytes,
            Err(ReadBoundedError::Protocol(err)) => return Err(err),
            Err(ReadBoundedError::TooLarge) => return Err(ErrorCode::Io),
            #[cfg(feature = "codemode")]
            Err(ReadBoundedError::BudgetExceeded { .. }) => return Err(ErrorCode::Io),
        };
        let text = String::from_utf8(bytes).map_err(|_| ErrorCode::Io)?;
        self.observe_read(path);
        Ok(parse_dir_names(&text, max_entries))
    }

    #[cfg(feature = "codemode")]
    async fn read_slice_opened(
        &self,
        fid: Fid,
        start_offset: u64,
        max_bytes: usize,
        reject_if_exceeds: bool,
        expected_file_bytes: u64,
        mut reservation: Option<&mut ReadBudgetReservation>,
    ) -> std::result::Result<Vec<u8>, ReadBoundedError> {
        let mut out = Vec::new();
        let mut offset = start_offset;
        loop {
            let remaining = max_bytes.saturating_sub(out.len());
            if remaining == 0 && !reject_if_exceeds {
                break;
            }
            let mut want_usize = if reject_if_exceeds {
                remaining.saturating_add(1).min(IO_CHUNK_BYTES)
            } else {
                remaining.min(IO_CHUNK_BYTES)
            };
            if let Some(res) = reservation.as_deref_mut() {
                let avail = res.remaining_reserved();
                if want_usize > avail {
                    let _ = res.try_reserve_more(want_usize - avail);
                }
                let avail = res.remaining_reserved();
                if avail == 0 {
                    if reject_if_exceeds
                        && out.len() as u64 == expected_file_bytes
                        && expected_file_bytes > 0
                    {
                        let probe = self
                            .read_at(fid, offset, 1)
                            .await
                            .map_err(ReadBoundedError::Protocol)?;
                        if probe.is_empty() {
                            break;
                        }
                        res.commit_chunk(probe.len());
                    }
                    return Err(ReadBoundedError::BudgetExceeded { limit: res.limit() });
                }
                want_usize = want_usize.min(avail);
            }
            let chunk = self
                .read_at(fid, offset, want_usize as u32)
                .await
                .map_err(ReadBoundedError::Protocol)?;
            if let Some(res) = reservation.as_deref_mut() {
                res.commit_chunk(chunk.len());
            }
            if chunk.is_empty() {
                break;
            }
            if chunk.len() > remaining {
                if reject_if_exceeds {
                    return Err(ReadBoundedError::TooLarge);
                }
                out.extend_from_slice(&chunk[..remaining]);
                break;
            }
            offset = offset.saturating_add(chunk.len() as u64);
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }

    #[cfg(not(feature = "codemode"))]
    async fn read_slice_opened(
        &self,
        fid: Fid,
        start_offset: u64,
        max_bytes: usize,
        reject_if_exceeds: bool,
    ) -> std::result::Result<Vec<u8>, ReadBoundedError> {
        let mut out = Vec::new();
        let mut offset = start_offset;
        loop {
            let remaining = max_bytes.saturating_sub(out.len());
            if remaining == 0 && !reject_if_exceeds {
                break;
            }
            let want_usize = if reject_if_exceeds {
                remaining.saturating_add(1).min(IO_CHUNK_BYTES)
            } else {
                remaining.min(IO_CHUNK_BYTES)
            };
            let chunk = self
                .read_at(fid, offset, want_usize as u32)
                .await
                .map_err(ReadBoundedError::Protocol)?;
            if chunk.is_empty() {
                break;
            }
            if chunk.len() > remaining {
                if reject_if_exceeds {
                    return Err(ReadBoundedError::TooLarge);
                }
                out.extend_from_slice(&chunk[..remaining]);
                break;
            }
            offset = offset.saturating_add(chunk.len() as u64);
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }

    async fn read_bounded_opened(
        &self,
        fid: Fid,
        max_bytes: usize,
    ) -> std::result::Result<Vec<u8>, ReadBoundedError> {
        #[cfg(feature = "codemode")]
        {
            self.read_slice_opened(fid, 0, max_bytes, true, 0, None)
                .await
        }
        #[cfg(not(feature = "codemode"))]
        {
            self.read_slice_opened(fid, 0, max_bytes, true).await
        }
    }

    async fn stat_raw(&self, path: &str) -> std::result::Result<Stat, ErrorCode> {
        let (fid, _) = self.walk_to(path).await?;
        let res = self.stat_fid(fid).await;
        self.clunk_quietly(fid).await;
        res
    }

    async fn walk_to(&self, path: &str) -> std::result::Result<(Fid, Qid), ErrorCode> {
        let fid = alloc_fid();
        match self
            .transport
            .call(Request::Walk {
                fid: Fid::ROOT,
                newfid: fid,
                names: split_path(path),
            })
            .await?
        {
            Response::Walk { qid } => Ok((fid, qid)),
            _ => Err(ErrorCode::Io),
        }
    }

    async fn stat_fid(&self, fid: Fid) -> std::result::Result<Stat, ErrorCode> {
        match self.transport.call(Request::Stat { fid }).await? {
            Response::Stat { stat } => Ok(stat),
            _ => Err(ErrorCode::Io),
        }
    }

    async fn open_fid(&self, fid: Fid, mode: OpenMode) -> std::result::Result<Qid, ErrorCode> {
        match self.transport.call(Request::Open { fid, mode }).await? {
            Response::Open { qid } => Ok(qid),
            _ => Err(ErrorCode::Io),
        }
    }

    async fn read_at(
        &self,
        fid: Fid,
        offset: u64,
        count: u32,
    ) -> std::result::Result<Vec<u8>, ErrorCode> {
        match self
            .transport
            .call(Request::Read { fid, offset, count })
            .await?
        {
            Response::Read { data } => Ok(data),
            _ => Err(ErrorCode::Io),
        }
    }

    async fn clunk(&self, fid: Fid) -> std::result::Result<(), ErrorCode> {
        match self.transport.call(Request::Clunk { fid }).await? {
            Response::Clunk => Ok(()),
            _ => Err(ErrorCode::Io),
        }
    }

    async fn clunk_quietly(&self, fid: Fid) {
        let _ = self.transport.call(Request::Clunk { fid }).await;
    }
}

fn alloc_fid() -> Fid {
    Fid::fresh()
}

fn split_path(path: &str) -> Vec<String> {
    path.split('/')
        .filter(|segment| !segment.is_empty())
        .map(str::to_string)
        .collect()
}

fn join_components(components: &[String]) -> String {
    if components.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", components.join("/"))
    }
}

fn join_child(parent: &str, child: &str) -> String {
    if parent == "/" {
        format!("/{child}")
    } else {
        format!("{parent}/{child}")
    }
}

fn special_file_error(path: &str, kind: FileKind) -> anyhow::Error {
    match kind {
        FileKind::File => anyhow!("Path '{path}' is not accessible as a regular file"),
        FileKind::Dir => anyhow!("Path '{path}' is a directory, not a regular file"),
        FileKind::Stream => {
            anyhow!("Path '{path}' is a live stream and cannot be accessed as a regular file")
        }
        FileKind::Clone => {
            anyhow!(
                "Path '{path}' is a clone control file and cannot be accessed as a regular file"
            )
        }
    }
}

fn ensure_regular_file(path: &str, kind: FileKind) -> Result<()> {
    match kind {
        FileKind::File => Ok(()),
        other => Err(special_file_error(path, other)),
    }
}

fn parse_dir_names(text: &str, max_entries: usize) -> (Vec<String>, bool) {
    let mut unique = BTreeSet::new();
    let mut truncated = false;
    for line in text.lines() {
        if line.is_empty() || line == "." || line == ".." || line.contains('/') {
            continue;
        }
        if unique.len() >= max_entries {
            if !unique.contains(line) {
                truncated = true;
                break;
            }
            continue;
        }
        unique.insert(line.to_string());
    }
    (unique.into_iter().collect(), truncated)
}

fn map_read_core_error(path: &str, err: ReadCoreError) -> anyhow::Error {
    match err {
        ReadCoreError::Protocol(ReadStage::Walk, err) => {
            anyhow!("Failed to open '{path}': {err}")
        }
        ReadCoreError::Protocol(ReadStage::Stat, err) => {
            anyhow!("Failed to stat '{path}': {err}")
        }
        ReadCoreError::Protocol(ReadStage::Open, err) => format_read_error(path, "open", err),
        ReadCoreError::Protocol(ReadStage::Read, err) => format_read_error(path, "read", err),
        ReadCoreError::SpecialFile(kind) => special_file_error(path, kind),
        ReadCoreError::TooLarge {
            actual: Some(actual),
            limit,
        } => anyhow!("File '{path}' ({actual} bytes) exceeds {limit} byte read limit"),
        ReadCoreError::TooLarge {
            actual: None,
            limit,
        } => anyhow!("File '{path}' exceeds {limit} byte read limit"),
        #[cfg(feature = "codemode")]
        ReadCoreError::BudgetExceeded { limit } => NamespaceReadBudgetExceeded { limit }.into(),
    }
}

fn format_read_error(path: &str, op: &str, err: ErrorCode) -> anyhow::Error {
    if err == ErrorCode::SecretRedacted {
        anyhow!(
            "Failed to {op} '{path}': secret-redacted (Layer 2 secret file requires explicit single-use human confirmation via request_mount before reading)"
        )
    } else {
        anyhow!("Failed to {op} '{path}': {err}")
    }
}

pub(crate) fn file_kind_label(kind: FileKind) -> &'static str {
    match kind {
        FileKind::Dir => "directory",
        FileKind::File => "file",
        FileKind::Stream => "stream",
        FileKind::Clone => "clone",
    }
}

#[cfg(test)]
#[path = "namespace_fs_tests.rs"]
mod tests;

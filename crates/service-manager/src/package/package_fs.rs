//! Hierarchical Plan 9 `aP` [`FileServer`] for Package Service (`/srv/package` -> `/mnt/package`).
//!
//! Layout:
//! ```text
//! /mnt/package/
//! ├── ctl                              # RW (commit-on-clunk): PackageCommand JSON
//! ├── events                           # RO FileKind::Stream: NDJSON PackageEvent lines
//! ├── lock                             # RO JSON: PackageLockDoc (durable q.lock)
//! ├── taps/
//! │   └── <tap>/
//! │       ├── meta.json                # RO JSON: TapMetaDoc
//! │       ├── index.json               # RO JSON: TapIndexDoc
//! │       └── status                   # RO JSON: TapStatusDoc
//! ├── staged/
//! │   └── <staged_id>/
//! │       └── review.json              # RO JSON: StagedPackageReview
//! ├── installed/
//! │   └── <pkg>/
//! │       ├── manifest.json            # RO JSON: PackageManifestDoc
//! │       ├── provenance.json          # RO JSON: PackageProvenance
//! │       ├── binding.json             # RO JSON: RootPackageBinding
//! │       ├── status                   # RO JSON: PackageStatusDoc (bool secret readiness only)
//! │       ├── pending_upgrade.json     # RO JSON: StagedPackageReview (only when upgrade_held)
//! │       ├── man/...                  # RO dir/files: package manuals (<manual_id>/<file>)
//! │       └── ctl                      # RW (commit-on-clunk): PackageItemCommand JSON
//! ├── catalog                          # RO JSON: PackageCatalog (compat)
//! ├── result                           # RO JSON: BTreeMap<String, PackageCommandResult>
//! └── status                           # RO text: "<action>:<message>\n" (compat)
//! ```

use std::collections::{BTreeSet, HashMap};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use alan_ap::{ErrorCode, Fid, FileKind, FileServer, Offset, OpenMode, Qid, Stat};
use async_trait::async_trait;
use tokio::sync::Mutex;

use super::remote::validate_tap_alias;
use super::wire_docs::{PackageCommand, PackageItemCommand};
use super::{MAX_COMMAND_BYTES, PackageService, validate_package_id};

const ROOT_ENTRIES: &[&str] = &[
    "catalog",
    "ctl",
    "events",
    "installed",
    "lock",
    "result",
    "staged",
    "status",
    "taps",
];

const TAP_ENTRIES: &[&str] = &["index.json", "meta.json", "status"];

const PACKAGE_BASE_ENTRIES: &[&str] = &[
    "binding.json",
    "ctl",
    "man",
    "manifest.json",
    "provenance.json",
    "status",
];

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Node {
    Root,
    Catalog,
    Ctl,
    Events,
    Lock,
    Result,
    Status,
    TapsDir,
    TapDir(String),
    TapMeta(String),
    TapIndex(String),
    TapStatus(String),
    StagedDir,
    StagedEntryDir(String),
    StagedReview(String),
    InstalledDir,
    PackageDir(String),
    PackageManifest(String),
    PackageProvenance(String),
    PackageBinding(String),
    PackageStatus(String),
    PackagePendingUpgrade(String),
    PackageCtl(String),
    PackageManDir(String, Vec<String>),
    PackageManFile(String, String),
}

impl Node {
    fn kind(&self) -> FileKind {
        match self {
            Self::Root
            | Self::TapsDir
            | Self::TapDir(_)
            | Self::StagedDir
            | Self::StagedEntryDir(_)
            | Self::InstalledDir
            | Self::PackageDir(_)
            | Self::PackageManDir(_, _) => FileKind::Dir,
            Self::Events => FileKind::Stream,
            Self::Catalog
            | Self::Ctl
            | Self::Lock
            | Self::Result
            | Self::Status
            | Self::TapMeta(_)
            | Self::TapIndex(_)
            | Self::TapStatus(_)
            | Self::StagedReview(_)
            | Self::PackageManifest(_)
            | Self::PackageProvenance(_)
            | Self::PackageBinding(_)
            | Self::PackageStatus(_)
            | Self::PackagePendingUpgrade(_)
            | Self::PackageCtl(_)
            | Self::PackageManFile(_, _) => FileKind::File,
        }
    }

    fn writable(&self) -> bool {
        matches!(self, Self::Ctl | Self::PackageCtl(_))
    }

    fn name(&self) -> String {
        match self {
            Self::Root => String::new(),
            Self::Catalog => "catalog".to_string(),
            Self::Ctl | Self::PackageCtl(_) => "ctl".to_string(),
            Self::Events => "events".to_string(),
            Self::Lock => "lock".to_string(),
            Self::Result => "result".to_string(),
            Self::Status | Self::TapStatus(_) | Self::PackageStatus(_) => "status".to_string(),
            Self::TapsDir => "taps".to_string(),
            Self::TapDir(alias) => alias.clone(),
            Self::TapMeta(_) => "meta.json".to_string(),
            Self::TapIndex(_) => "index.json".to_string(),
            Self::StagedDir => "staged".to_string(),
            Self::StagedEntryDir(id) => id.clone(),
            Self::StagedReview(_) => "review.json".to_string(),
            Self::InstalledDir => "installed".to_string(),
            Self::PackageDir(pkg) => pkg.clone(),
            Self::PackageManifest(_) => "manifest.json".to_string(),
            Self::PackageProvenance(_) => "provenance.json".to_string(),
            Self::PackageBinding(_) => "binding.json".to_string(),
            Self::PackagePendingUpgrade(_) => "pending_upgrade.json".to_string(),
            Self::PackageManDir(_, parts) => {
                parts.last().cloned().unwrap_or_else(|| "man".to_string())
            }
            Self::PackageManFile(_, rel) => {
                rel.rsplit('/').next().unwrap_or(rel.as_str()).to_string()
            }
        }
    }
}

struct FidState {
    node: Node,
    mode: Option<OpenMode>,
    read_buf: Vec<u8>,
    write_buf: Vec<u8>,
    write_failed: bool,
}

impl FidState {
    fn at(node: Node) -> Self {
        Self {
            node,
            mode: None,
            read_buf: Vec::new(),
            write_buf: Vec::new(),
            write_failed: false,
        }
    }
}

/// Hierarchical `aP` [`FileServer`] exposing `/srv/package` (`/mnt/package`).
pub struct PackageFs {
    service: Arc<PackageService>,
    fids: Mutex<HashMap<Fid, FidState>>,
}

impl PackageFs {
    /// Creates a new [`PackageFs`] view over `service`.
    pub fn new(service: Arc<PackageService>) -> Self {
        Self {
            service,
            fids: Mutex::new(HashMap::new()),
        }
    }

    async fn node_of(&self, fid: Fid) -> Result<Node, ErrorCode> {
        if fid == Fid::ROOT {
            return Ok(Node::Root);
        }
        self.fids
            .lock()
            .await
            .get(&fid)
            .map(|state| state.node.clone())
            .ok_or(ErrorCode::NotFound)
    }

    fn walk_step(&self, current: &Node, name: &str) -> Result<Node, ErrorCode> {
        if name.is_empty() || matches!(name, "." | "..") || name.contains(['/', '\\', '\0']) {
            return Err(ErrorCode::BadRequest);
        }
        match current {
            Node::Root => match name {
                "catalog" => Ok(Node::Catalog),
                "ctl" => Ok(Node::Ctl),
                "events" => Ok(Node::Events),
                "installed" => Ok(Node::InstalledDir),
                "lock" => Ok(Node::Lock),
                "result" => Ok(Node::Result),
                "staged" => Ok(Node::StagedDir),
                "status" => Ok(Node::Status),
                "taps" => Ok(Node::TapsDir),
                _ => Err(ErrorCode::NotFound),
            },
            Node::TapsDir => {
                validate_tap_alias(name).map_err(|_| ErrorCode::NotFound)?;
                if self.service.tap_meta(name).is_ok() {
                    Ok(Node::TapDir(name.to_string()))
                } else {
                    Err(ErrorCode::NotFound)
                }
            }
            Node::TapDir(alias) => match name {
                "meta.json" => Ok(Node::TapMeta(alias.clone())),
                "index.json" => Ok(Node::TapIndex(alias.clone())),
                "status" => Ok(Node::TapStatus(alias.clone())),
                _ => Err(ErrorCode::NotFound),
            },
            Node::StagedDir => {
                if self.service.staged_review(name).is_ok() {
                    Ok(Node::StagedEntryDir(name.to_string()))
                } else {
                    Err(ErrorCode::NotFound)
                }
            }
            Node::StagedEntryDir(id) => match name {
                "review.json" => Ok(Node::StagedReview(id.clone())),
                _ => Err(ErrorCode::NotFound),
            },
            Node::InstalledDir => {
                validate_package_id(name).map_err(|_| ErrorCode::NotFound)?;
                let catalog = self.service.catalog().map_err(|_| ErrorCode::Io)?;
                if catalog.packages.contains_key(name) {
                    Ok(Node::PackageDir(name.to_string()))
                } else {
                    Err(ErrorCode::NotFound)
                }
            }
            Node::PackageDir(pkg) => match name {
                "binding.json" => Ok(Node::PackageBinding(pkg.clone())),
                "ctl" => Ok(Node::PackageCtl(pkg.clone())),
                "man" => Ok(Node::PackageManDir(pkg.clone(), Vec::new())),
                "manifest.json" => Ok(Node::PackageManifest(pkg.clone())),
                "provenance.json" => Ok(Node::PackageProvenance(pkg.clone())),
                "status" => Ok(Node::PackageStatus(pkg.clone())),
                "pending_upgrade.json" => {
                    if self.service.pending_upgrade_for(pkg).is_some() {
                        Ok(Node::PackagePendingUpgrade(pkg.clone()))
                    } else {
                        Err(ErrorCode::NotFound)
                    }
                }
                _ => Err(ErrorCode::NotFound),
            },
            Node::PackageManDir(pkg, parts) => {
                let mut next_parts = parts.clone();
                next_parts.push(name.to_string());
                let rel = next_parts.join("/");
                let entries = self
                    .service
                    .package_manual_files(pkg)
                    .map_err(|_| ErrorCode::NotFound)?;
                if entries.contains(&rel) {
                    return Ok(Node::PackageManFile(pkg.clone(), rel));
                }
                let prefix = format!("{rel}/");
                if entries.iter().any(|path| path.starts_with(&prefix)) {
                    return Ok(Node::PackageManDir(pkg.clone(), next_parts));
                }
                Err(ErrorCode::NotFound)
            }
            _ => Err(ErrorCode::NotDirectory),
        }
    }

    fn render_bytes(&self, node: &Node) -> Result<Vec<u8>, ErrorCode> {
        match node {
            Node::Root => Ok(ROOT_ENTRIES.join("\n").into_bytes()),
            Node::TapsDir => Ok(self.service.tap_names_snapshot().join("\n").into_bytes()),
            Node::TapDir(alias) => {
                let _ = self
                    .service
                    .tap_meta(alias)
                    .map_err(|_| ErrorCode::NotFound)?;
                Ok(TAP_ENTRIES.join("\n").into_bytes())
            }
            Node::TapMeta(alias) => {
                let doc = self
                    .service
                    .tap_meta(alias)
                    .map_err(|_| ErrorCode::NotFound)?;
                encode_json_pretty(&doc)
            }
            Node::TapIndex(alias) => {
                let doc = self
                    .service
                    .tap_index(alias)
                    .map_err(|_| ErrorCode::NotFound)?;
                encode_json_pretty(&doc)
            }
            Node::TapStatus(alias) => {
                let doc = self
                    .service
                    .tap_status(alias)
                    .map_err(|_| ErrorCode::NotFound)?;
                encode_json_pretty(&doc)
            }
            Node::StagedDir => Ok(self.service.staged_ids_snapshot().join("\n").into_bytes()),
            Node::StagedEntryDir(id) => {
                let _ = self
                    .service
                    .staged_review(id)
                    .map_err(|_| ErrorCode::NotFound)?;
                Ok(b"review.json".to_vec())
            }
            Node::StagedReview(id) => {
                let doc = self
                    .service
                    .staged_review(id)
                    .map_err(|_| ErrorCode::NotFound)?;
                encode_json_pretty(&doc)
            }
            Node::InstalledDir => {
                let catalog = self.service.catalog().map_err(|_| ErrorCode::Io)?;
                let names = catalog
                    .packages
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("\n");
                Ok(names.into_bytes())
            }
            Node::PackageDir(pkg) => {
                let catalog = self.service.catalog().map_err(|_| ErrorCode::Io)?;
                if !catalog.packages.contains_key(pkg) {
                    return Err(ErrorCode::NotFound);
                }
                let mut entries: Vec<&str> = PACKAGE_BASE_ENTRIES.to_vec();
                if self.service.pending_upgrade_for(pkg).is_some() {
                    entries.push("pending_upgrade.json");
                    entries.sort_unstable();
                }
                Ok(entries.join("\n").into_bytes())
            }
            Node::Catalog => {
                let catalog = self.service.catalog().map_err(|_| ErrorCode::Io)?;
                serde_json::to_vec(&catalog).map_err(|_| ErrorCode::Io)
            }
            Node::Ctl => Ok(b"write one Package Service command\n".to_vec()),
            Node::Events => Ok(Vec::new()),
            Node::Lock => {
                let doc = self.service.lock_doc().map_err(|_| ErrorCode::Io)?;
                encode_json_pretty(&doc)
            }
            Node::Result => {
                let results = self.service.results_snapshot();
                serde_json::to_vec(&results).map_err(|_| ErrorCode::Io)
            }
            Node::Status => {
                let status = self.service.status_line();
                Ok(format!("{status}\n").into_bytes())
            }
            Node::PackageManifest(pkg) => {
                let doc = self
                    .service
                    .package_manifest_doc(pkg)
                    .map_err(|_| ErrorCode::NotFound)?;
                encode_json_pretty(&doc)
            }
            Node::PackageProvenance(pkg) => {
                let doc = self
                    .service
                    .package_provenance_doc(pkg)
                    .map_err(|_| ErrorCode::NotFound)?;
                encode_json_pretty(&doc)
            }
            Node::PackageBinding(pkg) => {
                let doc = self
                    .service
                    .package_binding_doc(pkg)
                    .map_err(|_| ErrorCode::NotFound)?;
                encode_json_pretty(&doc)
            }
            Node::PackageStatus(pkg) => {
                let doc = self
                    .service
                    .package_status_doc(pkg)
                    .map_err(|_| ErrorCode::NotFound)?;
                encode_json_pretty(&doc)
            }
            Node::PackagePendingUpgrade(pkg) => {
                let doc = self
                    .service
                    .pending_upgrade_for(pkg)
                    .ok_or(ErrorCode::NotFound)?;
                encode_json_pretty(&doc)
            }
            Node::PackageCtl(pkg) => {
                let catalog = self.service.catalog().map_err(|_| ErrorCode::Io)?;
                if !catalog.packages.contains_key(pkg) {
                    return Err(ErrorCode::NotFound);
                }
                Ok(format!("write one package command for `{pkg}`\n").into_bytes())
            }
            Node::PackageManDir(pkg, parts) => {
                let files = self
                    .service
                    .package_manual_files(pkg)
                    .map_err(|_| ErrorCode::NotFound)?;
                let prefix = if parts.is_empty() {
                    String::new()
                } else {
                    format!("{}/", parts.join("/"))
                };
                let mut children = BTreeSet::new();
                for path in files {
                    if let Some(rest) = path.strip_prefix(&prefix)
                        && let Some(first) = rest.split('/').next()
                        && !first.is_empty()
                    {
                        children.insert(first.to_string());
                    }
                }
                if !parts.is_empty() && children.is_empty() {
                    return Err(ErrorCode::NotFound);
                }
                Ok(children
                    .into_iter()
                    .collect::<Vec<_>>()
                    .join("\n")
                    .into_bytes())
            }
            Node::PackageManFile(pkg, rel) => self
                .service
                .read_package_manual_file(pkg, rel)
                .map_err(|_| ErrorCode::NotFound),
        }
    }
}

fn commit_control_write(
    service: &PackageService,
    node: &Node,
    bytes: &[u8],
) -> Result<(), ErrorCode> {
    match node {
        Node::Ctl => {
            let command: PackageCommand =
                serde_json::from_slice(bytes).map_err(|_| ErrorCode::BadRequest)?;
            service
                .execute(command)
                .map_err(|_| ErrorCode::BadRequest)?;
            Ok(())
        }
        Node::PackageCtl(pkg) => {
            let command: PackageItemCommand =
                serde_json::from_slice(bytes).map_err(|_| ErrorCode::BadRequest)?;
            service
                .execute_item_command(pkg, command)
                .map_err(|_| ErrorCode::BadRequest)?;
            Ok(())
        }
        _ => Err(ErrorCode::NoAccess),
    }
}

#[async_trait]
impl FileServer for PackageFs {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        let start = {
            let fids = self.fids.lock().await;
            if newfid == Fid::ROOT || fids.contains_key(&newfid) {
                return Err(ErrorCode::BadRequest);
            }
            if fid == Fid::ROOT {
                Node::Root
            } else {
                fids.get(&fid)
                    .map(|state| state.node.clone())
                    .ok_or(ErrorCode::NotFound)?
            }
        };

        let mut node = start;
        for name in names {
            node = self.walk_step(&node, name)?;
        }
        let qid = qid(&node);
        let mut fids = self.fids.lock().await;
        if fids.contains_key(&newfid) {
            return Err(ErrorCode::BadRequest);
        }
        fids.insert(newfid, FidState::at(node));
        Ok(qid)
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        let node = self.node_of(fid).await?;
        let allowed = match &node {
            n if n.writable() => matches!(mode, OpenMode::Read | OpenMode::Write),
            _ => mode == OpenMode::Read,
        };
        if !allowed {
            return Err(ErrorCode::NoAccess);
        }
        let read_buf = if mode == OpenMode::Read && node != Node::Events {
            self.render_bytes(&node)?
        } else {
            Vec::new()
        };
        if fid != Fid::ROOT {
            let mut fids = self.fids.lock().await;
            let state = fids.get_mut(&fid).ok_or(ErrorCode::NotFound)?;
            if state.mode.is_some() {
                return Err(ErrorCode::BadRequest);
            }
            state.mode = Some(mode);
            state.read_buf = read_buf;
        }
        Ok(qid(&node))
    }

    async fn read(&self, fid: Fid, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        if fid == Fid::ROOT {
            let bytes = self.render_bytes(&Node::Root)?;
            return Ok(slice_bytes(&bytes, offset, count));
        }
        let stream_check = {
            let fids = self.fids.lock().await;
            let state = fids.get(&fid).ok_or(ErrorCode::NotFound)?;
            if state.mode != Some(OpenMode::Read) {
                return Err(ErrorCode::NoAccess);
            }
            if state.node == Node::Events {
                None
            } else {
                Some(slice_bytes(&state.read_buf, offset, count))
            }
        };
        if let Some(chunk) = stream_check {
            return Ok(chunk);
        }
        Ok(self.service.events.read(offset, count).await)
    }

    async fn write(&self, fid: Fid, offset: Offset, data: &[u8]) -> Result<u32, ErrorCode> {
        let mut fids = self.fids.lock().await;
        let state = fids.get_mut(&fid).ok_or(ErrorCode::NotFound)?;
        if state.mode != Some(OpenMode::Write) || !state.node.writable() {
            return Err(ErrorCode::NoAccess);
        }
        if state.write_failed {
            return Err(ErrorCode::BadRequest);
        }
        let start = match usize::try_from(offset) {
            Ok(start) => start,
            Err(_) => {
                state.write_failed = true;
                return Err(ErrorCode::BadRequest);
            }
        };
        let end = match start.checked_add(data.len()) {
            Some(end) => end,
            None => {
                state.write_failed = true;
                return Err(ErrorCode::BadRequest);
            }
        };
        if end > MAX_COMMAND_BYTES {
            state.write_failed = true;
            return Err(ErrorCode::BadRequest);
        }
        state.write_buf.resize(state.write_buf.len().max(end), 0);
        state.write_buf[start..end].copy_from_slice(data);
        Ok(data.len() as u32)
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        let node = self.node_of(fid).await?;
        let length = if node == Node::Events {
            self.service.events.len()
        } else {
            let snapshot_length = self
                .fids
                .lock()
                .await
                .get(&fid)
                .filter(|state| state.mode == Some(OpenMode::Read))
                .map(|state| state.read_buf.len());
            match snapshot_length {
                Some(len) => len as u64,
                None => self.render_bytes(&node)?.len() as u64,
            }
        };
        Ok(Stat {
            name: node.name(),
            qid: qid(&node),
            length,
            executable: false,
            writable: node.writable(),
        })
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

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        if fid == Fid::ROOT {
            return Ok(());
        }
        let state = self
            .fids
            .lock()
            .await
            .remove(&fid)
            .ok_or(ErrorCode::NotFound)?;
        if state.node.writable() && state.mode == Some(OpenMode::Write) && !state.write_failed {
            let service = Arc::clone(&self.service);
            let node = state.node;
            let write_buf = state.write_buf;
            tokio::task::spawn_blocking(move || commit_control_write(&service, &node, &write_buf))
                .await
                .map_err(|_| ErrorCode::Io)??;
        }
        Ok(())
    }
}

fn slice_bytes(bytes: &[u8], offset: Offset, count: u32) -> Vec<u8> {
    let start = usize::try_from(offset)
        .unwrap_or(usize::MAX)
        .min(bytes.len());
    let end = start.saturating_add(count as usize).min(bytes.len());
    bytes[start..end].to_vec()
}

fn encode_json_pretty<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, ErrorCode> {
    let mut bytes = serde_json::to_vec_pretty(value).map_err(|_| ErrorCode::Io)?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn qid(node: &Node) -> Qid {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    node.hash(&mut hasher);
    Qid {
        kind: node.kind(),
        version: 0,
        path: hasher.finish(),
    }
}

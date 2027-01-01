//! Reusable in-memory `aP` [`FileServer`] supporting both read-only and writable trees
//! for `codemode` E2E taint and benchmark tests.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

use alan_ap::{ErrorCode, Fid, FileKind, FileServer, OpenMode, Qid, Stat};
use async_trait::async_trait;

#[derive(Clone)]
enum TreeNode {
    Dir,
    File(Vec<u8>),
}

struct TreeState {
    nodes: BTreeMap<String, TreeNode>,
    fids: HashMap<Fid, String>,
    versions: HashMap<String, u32>,
}

/// Reusable in-memory `aP` [`FileServer`] supporting both read-only and writable trees.
pub struct TestTreeFs {
    writable: bool,
    state: Mutex<TreeState>,
}

impl TestTreeFs {
    /// Create a read-only `FileServer` seeded with `/`-prefixed or relative file paths.
    pub fn read_only(entries: Vec<(String, Vec<u8>)>) -> Self {
        Self::build(false, entries)
    }

    /// Create a writable `FileServer` seeded with `/`-prefixed or relative file paths.
    pub fn writable(entries: Vec<(String, Vec<u8>)>) -> Self {
        Self::build(true, entries)
    }

    fn build(writable: bool, entries: Vec<(String, Vec<u8>)>) -> Self {
        let mut nodes = BTreeMap::new();
        nodes.insert("/".to_string(), TreeNode::Dir);
        for (raw_path, bytes) in entries {
            let path = normalize_tree_path(&raw_path);
            let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
            let mut prefix = String::new();
            for part in &parts[..parts.len().saturating_sub(1)] {
                prefix.push('/');
                prefix.push_str(part);
                nodes.entry(prefix.clone()).or_insert(TreeNode::Dir);
            }
            nodes.insert(path, TreeNode::File(bytes));
        }
        let mut fids = HashMap::new();
        fids.insert(Fid::ROOT, "/".to_string());
        Self {
            writable,
            state: Mutex::new(TreeState {
                nodes,
                fids,
                versions: HashMap::new(),
            }),
        }
    }

    /// Return whether a regular file currently exists at `path`.
    pub fn contains_file(&self, path: &str) -> bool {
        let normalized = normalize_tree_path(path);
        let guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        matches!(guard.nodes.get(&normalized), Some(TreeNode::File(_)))
    }

    fn qid_for(state: &TreeState, path: &str, node: &TreeNode) -> Qid {
        let kind = match node {
            TreeNode::Dir => FileKind::Dir,
            TreeNode::File(_) => FileKind::File,
        };
        let hash = path.bytes().fold(1u64, |acc, b| {
            acc.wrapping_mul(31).wrapping_add(u64::from(b))
        });
        Qid {
            kind,
            version: *state.versions.get(path).unwrap_or(&1),
            path: hash,
        }
    }

    fn direct_children(state: &TreeState, dir: &str) -> Vec<String> {
        let prefix = if dir == "/" {
            "/".to_string()
        } else {
            format!("{dir}/")
        };
        let mut names = Vec::new();
        for key in state.nodes.keys() {
            if key == dir {
                continue;
            }
            if let Some(rest) = key.strip_prefix(&prefix)
                && !rest.is_empty()
                && !rest.contains('/')
            {
                names.push(rest.to_string());
            }
        }
        names
    }
}

fn normalize_tree_path(raw: &str) -> String {
    let trimmed = raw.trim_matches('/');
    if trimmed.is_empty() {
        "/".to_string()
    } else {
        format!("/{trimmed}")
    }
}

fn join_tree_child(base: &str, name: &str) -> String {
    if base == "/" {
        format!("/{name}")
    } else {
        format!("{base}/{name}")
    }
}

#[async_trait]
impl FileServer for TestTreeFs {
    async fn walk(
        &self,
        fid: Fid,
        newfid: Fid,
        names: &[String],
    ) -> std::result::Result<Qid, ErrorCode> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut current = state.fids.get(&fid).cloned().ok_or(ErrorCode::NotFound)?;
        for name in names {
            current = join_tree_child(&current, name);
        }
        let node = state.nodes.get(&current).ok_or(ErrorCode::NotFound)?;
        let qid = Self::qid_for(&state, &current, node);
        state.fids.insert(newfid, current);
        Ok(qid)
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> std::result::Result<Qid, ErrorCode> {
        if mode.is_write() && !self.writable {
            return Err(ErrorCode::NoAccess);
        }
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let path = state.fids.get(&fid).cloned().ok_or(ErrorCode::NotFound)?;
        if mode == OpenMode::Write {
            match state.nodes.get_mut(&path) {
                Some(TreeNode::File(bytes)) => bytes.clear(),
                Some(TreeNode::Dir) => return Err(ErrorCode::IsDirectory),
                None => return Err(ErrorCode::NotFound),
            }
        }
        let node = state.nodes.get(&path).ok_or(ErrorCode::NotFound)?;
        Ok(Self::qid_for(&state, &path, node))
    }

    async fn read(
        &self,
        fid: Fid,
        offset: u64,
        count: u32,
    ) -> std::result::Result<Vec<u8>, ErrorCode> {
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let path = state.fids.get(&fid).ok_or(ErrorCode::NotFound)?.clone();
        let node = state.nodes.get(&path).ok_or(ErrorCode::NotFound)?;
        let data = match node {
            TreeNode::Dir => {
                let mut listing = Self::direct_children(&state, &path).join("\n");
                if !listing.is_empty() {
                    listing.push('\n');
                }
                listing.into_bytes()
            }
            TreeNode::File(bytes) => bytes.clone(),
        };
        let start = usize::try_from(offset).unwrap_or(data.len());
        if start >= data.len() {
            return Ok(Vec::new());
        }
        let end = start.saturating_add(count as usize).min(data.len());
        Ok(data[start..end].to_vec())
    }

    async fn write(&self, fid: Fid, offset: u64, data: &[u8]) -> Result<u32, ErrorCode> {
        if !self.writable {
            return Err(ErrorCode::NoAccess);
        }
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let path = state.fids.get(&fid).cloned().ok_or(ErrorCode::NotFound)?;
        let TreeNode::File(buf) = state.nodes.get_mut(&path).ok_or(ErrorCode::NotFound)? else {
            return Err(ErrorCode::IsDirectory);
        };
        let start = usize::try_from(offset).map_err(|_| ErrorCode::BadRequest)?;
        let end = start.checked_add(data.len()).ok_or(ErrorCode::BadRequest)?;
        if buf.len() < end {
            buf.resize(end, 0);
        }
        buf[start..end].copy_from_slice(data);
        *state.versions.entry(path).or_insert(1) += 1;
        u32::try_from(data.len()).map_err(|_| ErrorCode::BadRequest)
    }

    async fn create(
        &self,
        fid: Fid,
        newfid: Fid,
        name: &str,
        kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        if !self.writable {
            return Err(ErrorCode::NoAccess);
        }
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let parent = state.fids.get(&fid).cloned().ok_or(ErrorCode::NotFound)?;
        if !matches!(state.nodes.get(&parent), Some(TreeNode::Dir)) {
            return Err(ErrorCode::NotDirectory);
        }
        let child = join_tree_child(&parent, name);
        let node = match kind {
            FileKind::Dir => TreeNode::Dir,
            FileKind::File => TreeNode::File(Vec::new()),
            FileKind::Stream | FileKind::Clone => return Err(ErrorCode::Unsupported),
        };
        state.nodes.insert(child.clone(), node);
        let qid = Self::qid_for(
            &state,
            &child,
            state.nodes.get(&child).ok_or(ErrorCode::NotFound)?,
        );
        state.fids.insert(newfid, child);
        Ok(qid)
    }

    async fn remove(&self, fid: Fid) -> Result<(), ErrorCode> {
        if !self.writable {
            return Err(ErrorCode::NoAccess);
        }
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let path = state.fids.remove(&fid).ok_or(ErrorCode::NotFound)?;
        state.nodes.remove(&path);
        Ok(())
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let path = state.fids.get(&fid).ok_or(ErrorCode::NotFound)?;
        let node = state.nodes.get(path).ok_or(ErrorCode::NotFound)?;
        let length = match node {
            TreeNode::File(bytes) => bytes.len() as u64,
            TreeNode::Dir => 0,
        };
        let name = path
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("/")
            .to_string();
        Ok(Stat {
            qid: Self::qid_for(&state, path, node),
            name,
            length,
            writable: self.writable,
            executable: false,
        })
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.discard(fid).await
    }

    async fn discard(&self, fid: Fid) -> Result<(), ErrorCode> {
        if fid != Fid::ROOT {
            self.state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .fids
                .remove(&fid);
        }
        Ok(())
    }
}

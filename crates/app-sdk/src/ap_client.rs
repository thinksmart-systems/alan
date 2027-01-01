//! Lightweight `aP` client built strictly on [`alan_ap::FileServer`].

use std::sync::Arc;

use alan_ap::{
    ErrorCode, Fid, FileKind, FileServer, InProcessTransport, Offset, OpenMode, OwnedFid, Stat,
};
use anyhow::{Result, bail};

use alan_ap::READ_CHUNK_BYTES;

/// Lightweight client for walking, reading, writing, listing, and tailing files
/// over any [`alan_ap::FileServer`] (typically [`alan_ap::ImportedFileServer`]).
#[derive(Clone)]
pub struct ApClient {
    server: Arc<dyn FileServer>,
}

impl ApClient {
    /// Wrap any [`FileServer`] in an [`ApClient`].
    pub fn new(server: Arc<dyn FileServer>) -> Self {
        Self { server }
    }

    /// Underlying [`FileServer`] handle.
    pub fn server(&self) -> &Arc<dyn FileServer> {
        &self.server
    }

    fn reserve(&self) -> OwnedFid {
        OwnedFid::new(&InProcessTransport::new(self.server.clone()), Fid::fresh())
    }

    async fn walk_path(&self, path: &str) -> Result<OwnedFid, ErrorCode> {
        let owner = self.reserve();
        self.server
            .walk(Fid::ROOT, owner.fid(), &split_path(path))
            .await?;
        Ok(owner)
    }

    /// Read the full contents of a regular file at `path`.
    pub async fn read_file(&self, path: &str) -> Result<Vec<u8>> {
        let owner = self
            .walk_path(path)
            .await
            .map_err(|code| anyhow::anyhow!("walk `{path}`: {code}"))?;
        let fid = owner.fid();
        let res = async {
            self.server
                .open(fid, OpenMode::Read)
                .await
                .map_err(|code| anyhow::anyhow!("open `{path}` for read: {code}"))?;
            let mut offset: Offset = 0;
            let mut out = Vec::new();
            loop {
                let chunk = self
                    .server
                    .read(fid, offset, READ_CHUNK_BYTES)
                    .await
                    .map_err(|code| anyhow::anyhow!("read `{path}` at {offset}: {code}"))?;
                anyhow::ensure!(
                    chunk.len() <= READ_CHUNK_BYTES as usize,
                    "oversized read for {path}"
                );
                if chunk.is_empty() {
                    break;
                }
                offset += chunk.len() as u64;
                out.extend_from_slice(&chunk);
            }
            Ok(out)
        }
        .await;
        let _ = owner.discard().await;
        res
    }

    /// Write `data` to an existing file at `path`, committing on `clunk`.
    pub async fn write_file(&self, path: &str, data: &[u8]) -> Result<()> {
        let owner = self
            .walk_path(path)
            .await
            .map_err(|code| anyhow::anyhow!("walk `{path}`: {code}"))?;
        owner
            .write_document(OpenMode::Write, data)
            .await
            .map_err(|code| anyhow::anyhow!("write and commit `{path}`: {code}"))
    }

    /// Create a regular file at `path` (if absent) and write `data` to it.
    pub async fn create_and_write(&self, path: &str, data: &[u8]) -> Result<()> {
        let components = split_path(path);
        let Some((name, parent_parts)) = components.split_last() else {
            bail!("cannot create root path `{path}`");
        };
        let parent = self.reserve();
        self.server
            .walk(Fid::ROOT, parent.fid(), parent_parts)
            .await
            .map_err(|code| anyhow::anyhow!("walk parent of `{path}`: {code}"))?;
        let file = self.reserve();
        let result = self
            .server
            .create(parent.fid(), file.fid(), name, FileKind::File)
            .await;
        let _ = parent.discard().await;
        result.map_err(|code| anyhow::anyhow!("create `{path}`: {code}"))?;
        file.write_document(OpenMode::Write, data)
            .await
            .map_err(|code| anyhow::anyhow!("write and commit created `{path}`: {code}"))
    }

    /// List entry names in the directory at `path`.
    pub async fn list_dir(&self, path: &str) -> Result<Vec<String>> {
        let raw = self.read_file(path).await?;
        let text = String::from_utf8(raw)
            .map_err(|err| anyhow::anyhow!("directory listing `{path}` is not UTF-8: {err}"))?;
        Ok(text
            .lines()
            .filter(|line| !line.is_empty())
            .map(ToString::to_string)
            .collect())
    }

    /// Return `aP` [`Stat`] metadata for `path`.
    pub async fn stat(&self, path: &str) -> Result<Stat> {
        let owner = self
            .walk_path(path)
            .await
            .map_err(|code| anyhow::anyhow!("walk `{path}`: {code}"))?;
        let res = self
            .server
            .stat(owner.fid())
            .await
            .map_err(|code| anyhow::anyhow!("stat `{path}`: {code}"));
        let _ = owner.discard().await;
        res
    }

    /// Open a streaming offset reader on a `FileKind::Stream` file at `path`.
    pub async fn tail(&self, path: &str) -> Result<ApTail> {
        let owner = self
            .walk_path(path)
            .await
            .map_err(|code| anyhow::anyhow!("walk stream `{path}`: {code}"))?;
        if let Err(code) = self.server.open(owner.fid(), OpenMode::Read).await {
            let _ = owner.discard().await;
            bail!("open stream `{path}`: {code}");
        }
        Ok(ApTail {
            server: self.server.clone(),
            owner,
            offset: 0,
        })
    }
}

/// Offset-tracked streaming reader over an open `aP` `FileKind::Stream` fid.
pub struct ApTail {
    server: Arc<dyn FileServer>,
    owner: OwnedFid,
    offset: Offset,
}

impl ApTail {
    /// Current byte offset read from the stream.
    pub fn offset(&self) -> Offset {
        self.offset
    }

    /// Read the next chunk of up to `max_bytes` from the stream, advancing the
    /// internal offset automatically.
    pub async fn read(&mut self, max_bytes: u32) -> Result<Vec<u8>> {
        let chunk = self
            .server
            .read(self.owner.fid(), self.offset, max_bytes)
            .await
            .map_err(|code| {
                anyhow::anyhow!("read stream fid {}: {code}", self.owner.fid().as_u64())
            })?;
        self.offset += chunk.len() as u64;
        Ok(chunk)
    }

    /// Explicitly release the stream fid.
    pub async fn close(self) {
        let _ = self.owner.discard().await;
    }
}

fn split_path(path: &str) -> Vec<String> {
    path.split('/')
        .filter(|segment| !segment.is_empty())
        .map(ToString::to_string)
        .collect()
}

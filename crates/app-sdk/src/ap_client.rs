//! Lightweight `aP` client built strictly on [`alan_ap::FileServer`].

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use alan_ap::{ErrorCode, Fid, FileKind, FileServer, Offset, OpenMode, Stat};
use anyhow::{Result, bail};

const READ_CHUNK_SIZE: u32 = 64 * 1024;

/// Lightweight client for walking, reading, writing, listing, and tailing files
/// over any [`alan_ap::FileServer`] (typically [`alan_ap::ImportedFileServer`]).
#[derive(Clone)]
pub struct ApClient {
    server: Arc<dyn FileServer>,
    next_fid: Arc<AtomicU64>,
}

impl ApClient {
    /// Wrap any [`FileServer`] in an [`ApClient`].
    pub fn new(server: Arc<dyn FileServer>) -> Self {
        Self {
            server,
            next_fid: Arc::new(AtomicU64::new(1)),
        }
    }

    /// Underlying [`FileServer`] handle.
    pub fn server(&self) -> &Arc<dyn FileServer> {
        &self.server
    }

    fn alloc_fid(&self) -> Fid {
        let raw = self.next_fid.fetch_add(1, Ordering::Relaxed);
        if raw == 0 {
            Fid::new(self.next_fid.fetch_add(1, Ordering::Relaxed))
        } else {
            Fid::new(raw)
        }
    }

    async fn walk_path(&self, path: &str) -> Result<Fid, ErrorCode> {
        let components = split_path(path);
        let fid = self.alloc_fid();
        self.server.walk(Fid::ROOT, fid, &components).await?;
        Ok(fid)
    }

    /// Read the full contents of a regular file at `path`.
    pub async fn read_file(&self, path: &str) -> Result<Vec<u8>> {
        let fid = self
            .walk_path(path)
            .await
            .map_err(|code| anyhow::anyhow!("walk `{path}`: {code}"))?;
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
                    .read(fid, offset, READ_CHUNK_SIZE)
                    .await
                    .map_err(|code| anyhow::anyhow!("read `{path}` at {offset}: {code}"))?;
                if chunk.is_empty() {
                    break;
                }
                offset += chunk.len() as u64;
                out.extend_from_slice(&chunk);
            }
            Ok(out)
        }
        .await;
        let _ = self.server.clunk(fid).await;
        res
    }

    /// Write `data` to an existing file at `path`, committing on `clunk`.
    pub async fn write_file(&self, path: &str, data: &[u8]) -> Result<()> {
        let fid = self
            .walk_path(path)
            .await
            .map_err(|code| anyhow::anyhow!("walk `{path}`: {code}"))?;
        let write_res = async {
            self.server
                .open(fid, OpenMode::Write)
                .await
                .map_err(|code| anyhow::anyhow!("open `{path}` for write: {code}"))?;
            if data.is_empty() {
                self.server
                    .write(fid, 0, &[])
                    .await
                    .map_err(|code| anyhow::anyhow!("write empty `{path}`: {code}"))?;
            } else {
                let mut offset: Offset = 0;
                while (offset as usize) < data.len() {
                    let written = self
                        .server
                        .write(fid, offset, &data[offset as usize..])
                        .await
                        .map_err(|code| anyhow::anyhow!("write `{path}` at {offset}: {code}"))?;
                    if written == 0 {
                        bail!("short zero-byte write on `{path}`");
                    }
                    offset += u64::from(written);
                }
            }
            Ok(())
        }
        .await;
        let clunk_res = self.server.clunk(fid).await;
        write_res?;
        clunk_res.map_err(|code| anyhow::anyhow!("commit `{path}` on clunk: {code}"))
    }

    /// Create a regular file at `path` (if absent) and write `data` to it.
    pub async fn create_and_write(&self, path: &str, data: &[u8]) -> Result<()> {
        let components = split_path(path);
        let Some((name, parent_parts)) = components.split_last() else {
            bail!("cannot create root path `{path}`");
        };
        let parent_fid = self.alloc_fid();
        self.server
            .walk(Fid::ROOT, parent_fid, parent_parts)
            .await
            .map_err(|code| anyhow::anyhow!("walk parent of `{path}`: {code}"))?;
        let file_fid = self.alloc_fid();
        let create_res = self
            .server
            .create(parent_fid, file_fid, name, FileKind::File)
            .await;
        let _ = self.server.clunk(parent_fid).await;
        create_res.map_err(|code| anyhow::anyhow!("create `{path}`: {code}"))?;

        let write_res = async {
            self.server
                .open(file_fid, OpenMode::Write)
                .await
                .map_err(|code| anyhow::anyhow!("open created `{path}`: {code}"))?;
            let mut offset: Offset = 0;
            while (offset as usize) < data.len() {
                let written = self
                    .server
                    .write(file_fid, offset, &data[offset as usize..])
                    .await
                    .map_err(|code| anyhow::anyhow!("write `{path}`: {code}"))?;
                if written == 0 {
                    bail!("short zero-byte write on `{path}`");
                }
                offset += u64::from(written);
            }
            Ok(())
        }
        .await;
        let clunk_res = self.server.clunk(file_fid).await;
        write_res?;
        clunk_res.map_err(|code| anyhow::anyhow!("clunk created `{path}`: {code}"))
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
        let fid = self
            .walk_path(path)
            .await
            .map_err(|code| anyhow::anyhow!("walk `{path}`: {code}"))?;
        let res = self
            .server
            .stat(fid)
            .await
            .map_err(|code| anyhow::anyhow!("stat `{path}`: {code}"));
        let _ = self.server.clunk(fid).await;
        res
    }

    /// Open a streaming offset reader on a `FileKind::Stream` file at `path`.
    pub async fn tail(&self, path: &str) -> Result<ApTail> {
        let fid = self
            .walk_path(path)
            .await
            .map_err(|code| anyhow::anyhow!("walk stream `{path}`: {code}"))?;
        if let Err(code) = self.server.open(fid, OpenMode::Read).await {
            let _ = self.server.clunk(fid).await;
            bail!("open stream `{path}`: {code}");
        }
        Ok(ApTail {
            server: self.server.clone(),
            fid,
            offset: 0,
            closed: false,
        })
    }
}

/// Offset-tracked streaming reader over an open `aP` `FileKind::Stream` fid.
pub struct ApTail {
    server: Arc<dyn FileServer>,
    fid: Fid,
    offset: Offset,
    closed: bool,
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
            .read(self.fid, self.offset, max_bytes)
            .await
            .map_err(|code| anyhow::anyhow!("read stream fid {}: {code}", self.fid.as_u64()))?;
        self.offset += chunk.len() as u64;
        Ok(chunk)
    }

    /// Explicitly clunk the stream fid.
    pub async fn close(mut self) {
        self.closed = true;
        let _ = self.server.clunk(self.fid).await;
    }
}

impl Drop for ApTail {
    fn drop(&mut self) {
        if !self.closed {
            self.closed = true;
            let server = self.server.clone();
            let fid = self.fid;
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let _ = server.clunk(fid).await;
                });
            }
        }
    }
}

fn split_path(path: &str) -> Vec<String> {
    path.split('/')
        .filter(|segment| !segment.is_empty())
        .map(ToString::to_string)
        .collect()
}

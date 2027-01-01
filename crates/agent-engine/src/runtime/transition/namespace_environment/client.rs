use alan_ap::{ErrorCode, Fid, FileKind, InProcessTransport, OpenMode, Request, Response, Stat};
use anyhow::{Context, Result, bail};

#[derive(Debug, thiserror::Error)]
#[error("clone allocation was not opened")]
pub(super) struct CloneNotOpened;

pub(super) struct InputFrame {
    pub(super) message: String,
    pub(super) bytes_consumed: usize,
}

impl InputFrame {
    fn total_len(raw: &[u8]) -> Result<Option<usize>> {
        let Some(nl) = raw.iter().position(|&b| b == b'\n') else {
            return Ok(None);
        };
        let len: usize = std::str::from_utf8(&raw[..nl])
            .context("input frame length is not utf8")?
            .parse()
            .context("input frame length is not a number")?;
        let start = nl + 1;
        let end = start
            .checked_add(len)
            .context("input frame length overflowed")?;
        Ok(Some(end))
    }

    pub(super) fn parse_one(raw: &[u8]) -> Result<Self> {
        let end = Self::total_len(raw)?.context("input frame is missing length header")?;
        if raw.len() < end {
            bail!("input frame is truncated");
        }
        let start = raw
            .iter()
            .position(|&b| b == b'\n')
            .context("input frame is missing length header")?
            + 1;
        let message = String::from_utf8(raw[start..end].to_vec())
            .context("input frame payload is not utf8")?;
        Ok(Self {
            message,
            bytes_consumed: end,
        })
    }
}

enum ReadExtent {
    ReportedLength,
    AgentFsSnapshot,
}

#[derive(Clone)]
pub(super) struct NamespaceClient {
    fs: InProcessTransport,
}

pub(super) struct NamespaceFidGuard(alan_ap::OwnedFid);

impl NamespaceFidGuard {
    pub(super) fn fid(&self) -> Fid {
        self.0.fid()
    }
    pub(super) async fn close(self) -> Result<()> {
        Ok(self.0.commit().await?)
    }
    pub(super) async fn discard(self) -> Result<()> {
        Ok(self.0.discard().await?)
    }
    pub(super) async fn write_all(&self, bytes: &[u8]) -> Result<()> {
        Ok(self.0.write_all(bytes).await?)
    }
}

impl NamespaceClient {
    pub(super) fn new(fs: InProcessTransport) -> Self {
        Self { fs }
    }

    pub(super) async fn walk_to(
        &self,
        path: &str,
    ) -> std::result::Result<NamespaceFidGuard, ErrorCode> {
        let (owner, _) = alan_ap::OwnedFid::walk(&self.fs, &split_path(path)).await?;
        Ok(NamespaceFidGuard(owner))
    }

    pub(super) async fn open(&self, fid: Fid, mode: OpenMode) -> Result<FileKind> {
        match self.fs.call(Request::Open { fid, mode }).await? {
            Response::Open { qid } => Ok(qid.kind),
            _ => bail!("unexpected open response"),
        }
    }

    pub(super) async fn open_guarded_fid(
        &self,
        fid: NamespaceFidGuard,
        mode: OpenMode,
    ) -> Result<NamespaceFidGuard> {
        match self.open(fid.fid(), mode).await {
            Ok(_) => Ok(fid),
            Err(err) => {
                let _ = fid.discard().await;
                Err(err)
            }
        }
    }

    pub(super) async fn open_path_guarded(
        &self,
        path: &str,
        mode: OpenMode,
    ) -> Result<NamespaceFidGuard> {
        let fid = self.walk_to(path).await?;
        self.open_guarded_fid(fid, mode).await
    }

    pub(super) async fn read_at(&self, fid: Fid, offset: u64, count: u32) -> Result<Vec<u8>> {
        match self.fs.call(Request::Read { fid, offset, count }).await? {
            Response::Read { data } => Ok(data),
            _ => bail!("unexpected read response"),
        }
    }

    pub(super) async fn stat(&self, fid: Fid) -> Result<Stat> {
        match self.fs.call(Request::Stat { fid }).await? {
            Response::Stat { stat } => Ok(stat),
            _ => bail!("unexpected stat response"),
        }
    }

    async fn read_all_opened(&self, fid: Fid, extent: ReadExtent) -> Result<Vec<u8>> {
        let stat = self.stat(fid).await?;
        let bounded_length = match extent {
            ReadExtent::ReportedLength => {
                matches!(stat.qid.kind, FileKind::File | FileKind::Stream).then_some(stat.length)
            }
            // AgentFS pins a finite document on the first read. A prior stat may
            // describe an older, shorter version, so read that pinned copy to EOF.
            ReadExtent::AgentFsSnapshot if stat.qid.kind == FileKind::File => None,
            ReadExtent::AgentFsSnapshot => bail!("expected a finite AgentFS snapshot file"),
        };
        let mut offset = 0_u64;
        let mut data = Vec::new();
        loop {
            let count = bounded_length
                .map(|length| length.saturating_sub(offset).min(64 * 1024) as u32)
                .unwrap_or(64 * 1024);
            if count == 0 {
                break;
            }
            let chunk = self.read_at(fid, offset, count).await?;
            if chunk.is_empty() {
                break;
            }
            offset += chunk.len() as u64;
            data.extend_from_slice(&chunk);
        }
        Ok(data)
    }

    pub(super) async fn read_file(&self, path: &str) -> Result<Vec<u8>> {
        self.try_read_file(path)
            .await?
            .ok_or_else(|| ErrorCode::NotFound.into())
    }

    pub(super) async fn try_read_directory_names(&self, path: &str) -> Result<Option<Vec<String>>> {
        let fid = match self.walk_to(path).await {
            Ok(fid) => fid,
            Err(ErrorCode::NotFound) => return Ok(None),
            Err(error) => return Err(error).with_context(|| format!("walk to {path}")),
        };
        let guarded = self.open_guarded_fid(fid, OpenMode::Read).await?;
        if self.stat(guarded.fid()).await?.qid.kind != FileKind::Dir {
            bail!("{path} is not a directory");
        }
        let mut bytes = Vec::new();
        let mut offset = 0_u64;
        loop {
            let chunk = self.read_at(guarded.fid(), offset, 64 * 1024).await?;
            if chunk.is_empty() {
                break;
            }
            offset += chunk.len() as u64;
            bytes.extend_from_slice(&chunk);
        }
        guarded.close().await?;
        let listing = String::from_utf8(bytes).with_context(|| format!("read directory {path}"))?;
        Ok(Some(listing.lines().map(str::to_string).collect()))
    }

    pub(super) async fn try_read_file(&self, path: &str) -> Result<Option<Vec<u8>>> {
        self.try_read(path, ReadExtent::ReportedLength).await
    }

    pub(super) async fn try_read_snapshot(&self, path: &str) -> Result<Option<Vec<u8>>> {
        self.try_read(path, ReadExtent::AgentFsSnapshot).await
    }

    async fn try_read(&self, path: &str, extent: ReadExtent) -> Result<Option<Vec<u8>>> {
        let fid = match self.walk_to(path).await {
            Ok(fid) => fid,
            Err(ErrorCode::NotFound) => return Ok(None),
            Err(err) => return Err(err).with_context(|| format!("walk to {path}")),
        };

        let fid = self.open_guarded_fid(fid, OpenMode::Read).await?;
        let data = self.read_all_opened(fid.fid(), extent).await;
        let clunk = fid.close().await;
        match (data, clunk) {
            (Ok(data), Ok(())) => Ok(Some(data)),
            (Err(err), _) => Err(err),
            (_, Err(err)) => Err(err),
        }
    }

    pub(super) async fn try_read_file_bounded(
        &self,
        path: &str,
        max_bytes: usize,
    ) -> Result<Option<Vec<u8>>> {
        let fid = match self.walk_to(path).await {
            Ok(fid) => fid,
            Err(ErrorCode::NotFound | ErrorCode::NoAccess | ErrorCode::NotDirectory) => {
                return Ok(None);
            }
            Err(err) => return Err(err).with_context(|| format!("walk to {path}")),
        };

        let guarded = match self
            .fs
            .call(Request::Open {
                fid: fid.fid(),
                mode: OpenMode::Read,
            })
            .await
        {
            Ok(Response::Open { .. }) => fid,
            Ok(_) => {
                let _ = fid.discard().await;
                bail!("unexpected open response for {path}");
            }
            Err(ErrorCode::NotFound | ErrorCode::NoAccess | ErrorCode::IsDirectory) => {
                let _ = fid.discard().await;
                return Ok(None);
            }
            Err(err) => {
                let _ = fid.discard().await;
                return Err(err).with_context(|| format!("open {path} failed"));
            }
        };

        let read_limit = max_bytes.saturating_add(1);
        let data = async {
            if self.stat(guarded.fid()).await?.qid.kind != FileKind::File {
                return Ok(None);
            }
            let mut out = Vec::with_capacity(read_limit.min(8192));
            let mut offset = 0_u64;
            while out.len() < read_limit {
                let want = (read_limit - out.len()).min(64 * 1024) as u32;
                let chunk = self.read_at(guarded.fid(), offset, want).await?;
                if chunk.is_empty() {
                    break;
                }
                offset += chunk.len() as u64;
                out.extend_from_slice(&chunk);
            }
            Ok(Some(out))
        }
        .await;
        let clunk = guarded.close().await;
        match (data, clunk) {
            (Ok(data), Ok(())) => Ok(data),
            (Err(err), _) => Err(err),
            (_, Err(err)) => Err(err),
        }
    }

    pub(super) async fn read_file_range(
        &self,
        path: &str,
        offset: u64,
        length: u64,
    ) -> Result<Vec<u8>> {
        let fid = self.open_path_guarded(path, OpenMode::Read).await?;
        let data = self.read_range_opened(fid.fid(), offset, length).await;
        let clunk = fid.close().await;
        match (data, clunk) {
            (Ok(data), Ok(())) => Ok(data),
            (Err(err), _) => Err(err),
            (_, Err(err)) => Err(err),
        }
    }

    pub(super) async fn stat_path(&self, path: &str) -> Result<Stat> {
        let fid = self.walk_to(path).await?;
        let stat = self.stat(fid.fid()).await;
        let clunk = fid.close().await;
        match (stat, clunk) {
            (Ok(stat), Ok(())) => Ok(stat),
            (Err(err), _) => Err(err),
            (_, Err(err)) => Err(err),
        }
    }

    pub(super) async fn write_document(&self, path: &str, data: &[u8]) -> Result<()> {
        self.write_document_with_mode(path, data, OpenMode::Write)
            .await
    }

    pub(super) async fn write_exclusive_document(&self, path: &str, data: &[u8]) -> Result<()> {
        self.write_document_with_mode(path, data, OpenMode::WriteExclusive)
            .await
    }

    async fn write_document_with_mode(
        &self,
        path: &str,
        data: &[u8],
        mode: OpenMode,
    ) -> Result<()> {
        let fid = self.walk_to(path).await?;
        fid.0
            .write_document(mode, data)
            .await
            .with_context(|| format!("write {path}"))
    }

    pub(super) async fn write_at(&self, fid: Fid, offset: u64, data: &[u8]) -> Result<usize> {
        match self
            .fs
            .call(Request::Write {
                fid,
                offset,
                data: data.to_vec(),
            })
            .await?
        {
            Response::Write { count } => Ok(count as usize),
            _ => bail!("unexpected write response"),
        }
    }

    #[cfg(test)]
    pub(super) async fn clone_via_open(&self, path: &str) -> Result<String> {
        let mut id = None;
        self.clone_via_open_retained(path, &mut id).await?;
        id.context("clone read did not retain an ID")
    }

    pub(super) async fn clone_via_open_retained(
        &self,
        path: &str,
        retained: &mut Option<String>,
    ) -> Result<()> {
        let fid = self.walk_to(path).await.context(CloneNotOpened)?;
        let read = async {
            // A dial-time rejection never allocated an operation. Preserve
            // uncertainty for lost replies and for any error after open.
            if let Err(error) = self.open(fid.fid(), OpenMode::ReadWrite).await {
                return Err(match error.downcast_ref::<ErrorCode>() {
                    Some(ErrorCode::NoAccess | ErrorCode::RateLimited) => {
                        error.context(CloneNotOpened)
                    }
                    _ => error,
                });
            }
            let id = String::from_utf8(self.read_at(fid.fid(), 0, 128).await?)
                .with_context(|| format!("{path} returned non-utf8 id"))?;
            *retained = Some(id);
            Ok(())
        }
        .await;
        match read {
            Ok(()) => fid.close().await,
            Err(error) => {
                let _ = fid.discard().await;
                Err(error)
            }
        }
    }

    pub(super) async fn clone_with_document(&self, path: &str, data: &[u8]) -> Result<String> {
        let mut id = None;
        self.clone_with_document_retained(path, data, &mut id)
            .await?;
        id.context("clone read did not retain an ID")
    }

    pub(super) async fn clone_with_document_retained(
        &self,
        path: &str,
        data: &[u8],
        retained: &mut Option<String>,
    ) -> Result<()> {
        let fid = self.walk_to(path).await.context(CloneNotOpened)?.0;
        let write = async {
            self.open(fid.fid(), OpenMode::ReadWrite).await?;
            let id = String::from_utf8(self.read_at(fid.fid(), 0, 128).await?)
                .with_context(|| format!("{path} returned non-utf8 id"))?;
            *retained = Some(id);
            fid.write_all(data).await?;
            Ok::<_, anyhow::Error>(())
        }
        .await;
        if let Err(error) = write {
            let _ = fid.discard().await;
            return Err(error);
        }
        Ok(fid.commit().await?)
    }

    pub(super) async fn read_stream_from(&self, path: &str, offset: u64) -> Result<Vec<u8>> {
        let fid = self.open_path_guarded(path, OpenMode::Read).await?;
        let data = async {
            let mut data = self.read_at(fid.fid(), offset, 64 * 1024).await?;
            let total_len =
                InputFrame::total_len(&data)?.context("input frame is missing length header")?;
            while data.len() < total_len {
                let remaining = total_len - data.len();
                let count = remaining.min(64 * 1024) as u32;
                if count == 0 {
                    bail!("input frame is truncated");
                }
                let chunk = self
                    .read_at(fid.fid(), offset + data.len() as u64, count)
                    .await?;
                if chunk.is_empty() {
                    bail!("input frame is truncated");
                }
                data.extend_from_slice(&chunk);
            }
            Ok(data)
        }
        .await;
        let clunk = fid.close().await;
        match (data, clunk) {
            (Ok(data), Ok(())) => Ok(data),
            (Err(err), _) => Err(err),
            (_, Err(err)) => Err(err),
        }
    }

    async fn read_range_opened(&self, fid: Fid, offset: u64, length: u64) -> Result<Vec<u8>> {
        let mut next_offset = offset;
        let mut remaining = length;
        let mut data = Vec::with_capacity(length.min(64 * 1024) as usize);
        while remaining > 0 {
            let count = remaining.min(64 * 1024) as u32;
            let chunk = self.read_at(fid, next_offset, count).await?;
            if chunk.is_empty() {
                bail!("file ended before requested range was reached");
            }
            next_offset += chunk.len() as u64;
            remaining = remaining
                .checked_sub(chunk.len() as u64)
                .context("read exceeded requested range")?;
            data.extend_from_slice(&chunk);
        }
        Ok(data)
    }
}

fn split_path(path: &str) -> Vec<String> {
    path.split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

#[tokio::test]
async fn shell_polling_cannot_reuse_a_live_engine_fid() {
    use alan_kernel::{Access, MountFs, Namespace};
    use std::sync::Arc;
    let mut ns = Namespace::new();
    ns.mount(
        "/agent/9",
        InProcessTransport::new(Arc::new(alan_agentfs::AgentFs::new())),
        Access::ReadWrite,
    );
    let fs = InProcessTransport::new(Arc::new(MountFs::new(ns)));
    let client = NamespaceClient::new(fs.clone());
    let shell = alan_shell::Shell::new(fs);
    let fid = client.walk_to("/agent/9/io/input").await.unwrap();
    client.open(fid.fid(), OpenMode::Read).await.unwrap();
    // Two waiting children can produce this many probes in seconds.
    for probe in 1..=12_000 {
        shell
            .stat("/agent/9/machine/ui/activity")
            .await
            .unwrap_or_else(|e| panic!("probe {probe} failed with a live fid: {e:?}"));
    }
    fid.close().await.unwrap();
}

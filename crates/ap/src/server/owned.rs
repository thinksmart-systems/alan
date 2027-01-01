//! Client-side ownership for one walk or create. Cancellation is abandonment.
use super::{ErrorCode, Fid, InProcessTransport};

/// One client-owned reservation or live handle. Install before the walk/create
/// await. Explicitly finish successful documents, discard on ordinary errors.
/// Dropping a cancelled future schedules the same non-committing release.
#[must_use]
pub struct OwnedFid {
    transport: InProcessTransport,
    fid: Fid,
    active: bool,
}

impl OwnedFid {
    /// Take responsibility for this client's fresh, non-root fid.
    pub fn new(transport: &InProcessTransport, fid: Fid) -> Self {
        debug_assert_ne!(fid, Fid::ROOT);
        Self {
            transport: transport.clone(),
            fid,
            active: true,
        }
    }

    /// Guard a fresh reservation before dispatching a walk from the root.
    pub async fn walk(
        transport: &InProcessTransport,
        names: &[String],
    ) -> Result<(Self, super::Qid), ErrorCode> {
        let mut owner = Self::new(transport, Fid::fresh());
        match transport.server.walk(Fid::ROOT, owner.fid, names).await {
            Ok(qid) => Ok((owner, qid)),
            Err(error) => {
                // A lost IO reply may follow an actual bind. Other
                // acknowledged rejections did not allocate a handle.
                owner.active = error == ErrorCode::Io;
                Err(error)
            }
        }
    }

    /// The handle to use for aP operations until release.
    pub fn fid(&self) -> Fid {
        self.fid
    }

    /// Write the entire document, including a single intentional empty write.
    /// A valid short count advances the offset. Invalid counts never commit.
    pub async fn write_all(&self, mut bytes: &[u8]) -> Result<(), ErrorCode> {
        let mut offset = 0;
        loop {
            let chunk = &bytes[..bytes.len().min(64 * 1024)];
            let count = self.transport.server.write(self.fid, offset, chunk).await? as usize;
            if count > chunk.len() || (count == 0 && !chunk.is_empty()) {
                return Err(ErrorCode::Io);
            }
            bytes = &bytes[count..];
            if bytes.is_empty() {
                return Ok(());
            }
            offset += count as u64;
        }
    }

    /// Finish a read-only operation. A successful read uses the original aP
    /// Clunk so the connection stays usable with a read-only legacy peer.
    /// Cleanup errors do not overwrite the read result. Never use this on a
    /// writable fid or after a clone open.
    pub async fn finish_read<T, E>(self, result: Result<T, E>) -> Result<T, E> {
        if result.is_ok() {
            let _ = self.commit().await;
        } else {
            let _ = self.discard().await;
        }
        result
    }

    /// Transfer a completed document once. A lost reply is not a retry signal.
    pub async fn commit(mut self) -> Result<(), ErrorCode> {
        self.active = false;
        let transport = self.transport.clone();
        let fid = self.fid;
        // A cancelled caller loses the reply, not the submitted release.
        tokio::spawn(async move { transport.server.clunk(fid).await })
            .await
            .map_err(|_| ErrorCode::Io)?
    }

    /// Release an uncommitted handle.
    pub async fn discard(mut self) -> Result<(), ErrorCode> {
        self.active = false;
        let transport = self.transport.clone();
        let fid = self.fid;
        // A cancelled caller loses the reply, not the submitted release.
        tokio::spawn(async move { transport.server.discard(fid).await })
            .await
            .map_err(|_| ErrorCode::Io)?
    }
}

impl Drop for OwnedFid {
    fn drop(&mut self) {
        if self.active
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let transport = self.transport.clone();
            let fid = self.fid;
            runtime.spawn(async move {
                let _ = transport.server.discard(fid).await;
            });
        }
    }
}

impl OwnedFid {
    /// Open and write a regular document. Only complete input reaches clunk.
    pub async fn write_document(self, mode: super::OpenMode, data: &[u8]) -> Result<(), ErrorCode> {
        let write = async {
            self.transport.server.open(self.fid, mode).await?;
            self.write_all(data).await
        }
        .await;
        if let Err(error) = write {
            let _ = self.discard().await;
            return Err(error);
        }
        self.commit().await
    }
}

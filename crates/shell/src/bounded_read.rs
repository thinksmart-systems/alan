//! Finite reads and live tails retain their descriptor owner across acquisition and cleanup.
use super::*;
use std::time::Duration;

const CLEANUP_TIMEOUT: Duration = Duration::from_secs(1);

pub(super) struct ReadFid {
    shell: Shell,
    fid: Fid,
    active: bool,
}

impl ReadFid {
    pub(super) fn new(shell: &Shell) -> Self {
        Self {
            shell: shell.clone(),
            fid: Fid::fresh(),
            active: true,
        }
    }

    pub(super) fn target(&self) -> (&Shell, Fid) {
        (&self.shell, self.fid)
    }

    pub(super) async fn open(&mut self, path: &str) -> Result<(), ErrorCode> {
        let (shell, fid) = self.target();
        match shell
            .fs
            .call(Request::Walk {
                fid: Fid::ROOT,
                newfid: fid,
                names: split_path(path),
            })
            .await
        {
            Ok(Response::Walk { .. }) => shell.open(fid, OpenMode::Read).await.map(|_| ()),
            Ok(_) => Err(ErrorCode::Io),
            Err(error) => {
                // A definite rejection allocated nothing. Cancellation or
                // lost IO can still leave a bound fid on the other side.
                self.active = error == ErrorCode::Io;
                Err(error)
            }
        }
    }

    pub(super) async fn close(&mut self, completed: bool) -> Result<(), ErrorCode> {
        if !std::mem::take(&mut self.active) {
            return Ok(());
        }
        let fs = self.shell.fs.clone();
        let fid = self.fid;
        tokio::spawn(async move {
            let request = if completed {
                Request::Clunk { fid }
            } else {
                Request::Discard { fid }
            };
            match tokio::time::timeout(CLEANUP_TIMEOUT, fs.call(request)).await {
                Ok(Ok(Response::Clunk)) if completed => Ok(()),
                Ok(Ok(Response::Discard)) if !completed => Ok(()),
                Ok(Err(error)) => Err(error),
                _ => Err(ErrorCode::Io),
            }
        })
        .await
        .map_err(|_| ErrorCode::Io)?
    }
}

impl Drop for ReadFid {
    fn drop(&mut self) {
        // An aborted caller still owes cleanup for a walk that already bound
        // its fid. The cleanup itself must not retain a stuck server forever.
        if std::mem::replace(&mut self.active, false)
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let shell = self.shell.clone();
            let fid = self.fid;
            handle.spawn(async move {
                let _ =
                    tokio::time::timeout(CLEANUP_TIMEOUT, shell.fs.call(Request::Discard { fid }))
                        .await;
            });
        }
    }
}

impl Shell {
    /// Read an exact finite range, or the current remainder when `length` is
    /// `None`. One timeout covers walk, open, stat and all reads; cleanup has a
    /// separate one-second bound and is also attempted if the caller is aborted.
    /// Oversized, missing, short and timed-out ranges return an error.
    pub async fn read_range_bounded(
        &self,
        path: &str,
        offset: u64,
        length: Option<u64>,
        max_bytes: u64,
        timeout: Duration,
    ) -> Result<Vec<u8>, ErrorCode> {
        let mut owner = ReadFid::new(self);
        let result = tokio::time::timeout(timeout, async {
            owner.open(path).await?;
            let (_, fid) = owner.target();
            let available = self.length(fid).await?;
            let remaining = available.checked_sub(offset).ok_or(ErrorCode::NotFound)?;
            let length = length.unwrap_or(remaining);
            offset.checked_add(length).ok_or(ErrorCode::BadRequest)?;
            if length > max_bytes {
                return Err(ErrorCode::BadRequest);
            }
            if length > remaining {
                return Err(ErrorCode::NotFound);
            }
            let mut bytes = Vec::new();
            while (bytes.len() as u64) < length {
                let count =
                    (length - bytes.len() as u64).min(u64::from(alan_ap::READ_CHUNK_BYTES)) as u32;
                let chunk = self
                    .read_at(fid, offset + bytes.len() as u64, count)
                    .await?;
                if chunk.is_empty() || chunk.len() > count as usize {
                    return Err(ErrorCode::Io);
                }
                bytes.extend(chunk);
            }
            Ok(bytes)
        })
        .await
        .map_err(|_| ErrorCode::Io)
        .and_then(|result| result);
        let close = owner.close(result.is_ok()).await;
        match result {
            Err(error) => Err(error),
            Ok(bytes) => close.map(|()| bytes),
        }
    }
}

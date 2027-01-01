//! Per-fid storage for open snapshots and documents that commit on clunk.

use crate::{ErrorCode, Offset};
use std::sync::Arc;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

// The attachment supplies accounting, never authority. A document retains its
// charge even when ownership moves out of the request that allocated it.
tokio::task_local! {
    pub(crate) static BUFFER_BUDGET: Arc<Semaphore>;
}

pub(crate) fn current_budget() -> Option<Arc<Semaphore>> {
    BUFFER_BUDGET.try_with(Arc::clone).ok()
}

/// An open document. Only a successful write (including an empty one) can
/// produce a value for the owner to validate and publish at clunk.
#[derive(Debug, Default)]
pub struct Document {
    buffer: FidBuffer,
    state: State,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    #[default]
    Untouched,
    Written,
    Failed,
}

/// Bytes retained by one fid. An exported handle keeps the charge for
/// its snapshot until the last owner drops it. Local limits still apply.
#[derive(Debug, Default)]
pub struct FidBuffer {
    bytes: Vec<u8>,
    bytes_held: Option<OwnedSemaphorePermit>,
}

impl std::ops::Deref for FidBuffer {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.bytes
    }
}

impl FidBuffer {
    /// Retire a stale snapshot before reserving its replacement, so an
    /// offset-zero refresh can reuse the same quota even at the limit.
    pub fn refresh(slot: &mut Option<Self>, bytes: Vec<u8>) -> Result<&Self, ErrorCode> {
        *slot = None;
        Ok(slot.insert(Self::new(bytes)?))
    }

    /// Reserve the entire snapshot before installing it in the open file.
    pub fn new(bytes: Vec<u8>) -> Result<Self, ErrorCode> {
        let mut buffer = Self::default();
        buffer.charge(bytes.len())?;
        buffer.bytes = bytes;
        Ok(buffer)
    }

    /// Serve a page without charging again.
    pub fn read(&self, offset: Offset, count: u32) -> Vec<u8> {
        crate::slice_bytes(&self.bytes, offset, count)
    }

    fn charge(&mut self, end: usize) -> Result<(), ErrorCode> {
        if end <= self.bytes.len() {
            return Ok(());
        }
        let budget = self
            .bytes_held
            .as_ref()
            .map(|p| p.semaphore().clone())
            .or_else(current_budget);
        let Some(budget) = budget else {
            return Ok(());
        };
        let already = self
            .bytes_held
            .as_ref()
            .map_or(0, OwnedSemaphorePermit::num_permits);
        let more = u32::try_from(end - already).map_err(|_| ErrorCode::RateLimited)?;
        let permits = budget
            .try_acquire_many_owned(more)
            .map_err(|_| ErrorCode::RateLimited)?;
        match &mut self.bytes_held {
            Some(held) => held.merge(permits),
            None => self.bytes_held = Some(permits),
        }
        Ok(())
    }
}

impl Document {
    /// Start an offset edit without publishing the seed on an untouched clunk.
    pub fn seeded(bytes: Vec<u8>) -> Result<Self, ErrorCode> {
        Ok(Self {
            buffer: FidBuffer::new(bytes)?,
            state: State::Untouched,
        })
    }

    /// Place a chunk, zero-filling gaps. A rejected chunk invalidates all
    /// earlier bytes on this fid, even when they form a valid document.
    pub fn write(&mut self, offset: Offset, data: &[u8], limit: usize) -> Result<u32, ErrorCode> {
        if self.state == State::Failed {
            return Err(ErrorCode::BadRequest);
        }
        let result = checked_range(offset, data, limit).and_then(|range| {
            self.buffer.charge(range.end)?;
            Ok(put(&mut self.buffer.bytes, range, data))
        });
        if result.is_err() {
            self.fail();
        } else {
            self.state = State::Written;
        }
        result
    }

    /// Accept only the next contiguous chunk of a sequential document.
    pub fn append(&mut self, offset: Offset, data: &[u8], limit: usize) -> Result<u32, ErrorCode> {
        if offset != self.buffer.bytes.len() as u64 {
            self.fail();
            return Err(ErrorCode::BadRequest);
        }
        self.write(offset, data, limit)
    }

    /// Invalidate the document when the owner rejects a write before copying it.
    pub fn fail(&mut self) {
        self.buffer = FidBuffer::default();
        self.state = State::Failed;
    }

    /// Borrow staged bytes for a file supporting read-your-writes.
    pub fn written(&self) -> Option<&[u8]> {
        (self.state == State::Written).then_some(&self.buffer.bytes)
    }

    /// Consume the document, preserving the distinction between an untouched
    /// fid, a successful (possibly empty) write, and a failed write.
    pub fn finish(self) -> Result<Option<Vec<u8>>, ErrorCode> {
        match self.state {
            State::Untouched => Ok(None),
            State::Written => Ok(Some(self.buffer.bytes)),
            State::Failed => Err(ErrorCode::BadRequest),
        }
    }
}

pub(crate) fn write_at(
    buf: &mut Vec<u8>,
    offset: Offset,
    data: &[u8],
    limit: usize,
) -> Result<u32, ErrorCode> {
    let range = checked_range(offset, data, limit)?;
    Ok(put(buf, range, data))
}

fn checked_range(
    offset: Offset,
    data: &[u8],
    limit: usize,
) -> Result<std::ops::Range<usize>, ErrorCode> {
    u32::try_from(data.len()).map_err(|_| ErrorCode::BadRequest)?;
    let start = usize::try_from(offset).map_err(|_| ErrorCode::BadRequest)?;
    let end = start
        .checked_add(data.len())
        .filter(|&end| end <= limit)
        .ok_or(ErrorCode::BadRequest)?;
    Ok(start..end)
}

fn put(buf: &mut Vec<u8>, range: std::ops::Range<usize>, data: &[u8]) -> u32 {
    if buf.len() < range.end {
        buf.resize(range.end, 0);
    }
    buf[range].copy_from_slice(data);
    data.len() as u32
}

#[tokio::test]
async fn refresh_reuses_full_quota_and_retires_stale_pages_on_failure() {
    let budget = Arc::new(Semaphore::new(4));
    BUFFER_BUDGET
        .scope(budget.clone(), async {
            let mut cache = Some(FidBuffer::new(vec![0; 4]).unwrap());
            let page = FidBuffer::refresh(&mut cache, b"abcd".to_vec()).unwrap();
            assert_eq!(page.read(1, 2), b"bc");
            assert_eq!(budget.available_permits(), 0);
            assert_eq!(
                FidBuffer::refresh(&mut cache, vec![0; 5]).unwrap_err(),
                ErrorCode::RateLimited
            );
            assert!(cache.is_none());
            assert_eq!(budget.available_permits(), 4);
            FidBuffer::refresh(&mut cache, vec![0; 3]).unwrap();
            assert_eq!(budget.available_permits(), 1);
        })
        .await;
    assert_eq!(budget.available_permits(), 4);
}

#[tokio::test]
async fn cached_pages_and_staged_documents_share_the_attachment_budget() {
    let budget = Arc::new(Semaphore::new(8));
    BUFFER_BUDGET
        .scope(budget.clone(), async {
            let listing = FidBuffer::new(b"a\nbc".to_vec()).unwrap();
            assert_eq!(listing.read(1, 2), b"\nb");
            assert_eq!(listing.read(3, 2), b"c");
            let mut doc = Document::default();
            doc.write(3, b"x", 8).unwrap();
            assert_eq!(budget.available_permits(), 0);
            assert!(matches!(
                FidBuffer::new(vec![0]),
                Err(ErrorCode::RateLimited)
            ));
            drop(listing);
            doc.write(4, b"more", 8).unwrap();
            assert_eq!(doc.written(), Some(b"\0\0\0xmore".as_slice()));
        })
        .await;
    assert_eq!(budget.available_permits(), 8);
}
